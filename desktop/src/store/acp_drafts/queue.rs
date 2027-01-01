//! Pending follow-ups are local drafts. A durable claim fences off a question
//! that might already have been sent, including after a crash. It conveys no
//! permission to run, resume, reuse a model or forward history.
use super::*;

const LIMIT: usize = 32;
const STALE: &str = "追问或草稿已变化，请重新核对。";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Queued {
    pub id: i64,
    pub goal: String,
    pub intent: String,
    pub connection_id: String,
    pub name: String,
    pub claimed: bool,
}

fn changed(result: rusqlite::Result<usize>) -> Result<()> {
    match result.map_err(db_error)? {
        1 => Ok(()),
        _ => Err(STALE.into()),
    }
}

fn delete(tx: &Connection, thread: i64, project: Option<&str>, item: &Queued) -> Result<()> {
    changed(tx.execute(
        "DELETE FROM acp_queue WHERE thread=? AND project IS ? AND id=? AND goal=? AND intent=?
         AND connection_id=? AND name=? AND claimed=?",
        params![
            thread,
            project,
            item.id,
            item.goal,
            item.intent,
            item.connection_id,
            item.name,
            item.claimed
        ],
    ))
}

impl Store {
    pub(crate) fn acp_queue(&self, thread: i64, project: Option<&str>) -> Result<Vec<Queued>> {
        if thread == 0 {
            return Ok(Vec::new());
        }
        self.with_acp_history(thread, project, |tx| {
            let mut query = tx
                .prepare(
                    "SELECT id,goal,intent,connection_id,name,claimed FROM acp_queue
                 WHERE thread=? AND project IS ? ORDER BY id",
                )
                .map_err(db_error)?;
            query
                .query_map(params![thread, project], |row| {
                    Ok(Queued {
                        id: row.get(0)?,
                        goal: row.get(1)?,
                        intent: row.get(2)?,
                        connection_id: row.get(3)?,
                        name: row.get(4)?,
                        claimed: row.get(5)?,
                    })
                })
                .map_err(db_error)?
                .collect::<rusqlite::Result<_>>()
                .map_err(db_error)
        })
    }

    pub(crate) fn enqueue_acp(
        &self,
        thread: i64,
        project: Option<&str>,
        draft: &Draft,
        name: &str,
    ) -> Result<Queued> {
        if draft.attempted.is_some() {
            return Err("这条追问已尝试发送，请先核对执行结果。".into());
        }
        let connection_id = draft
            .connection_id
            .as_deref()
            .filter(|id| !id.trim().is_empty() && id.len() <= 256)
            .ok_or("请先选择外部助手。")?;
        if draft.goal.len() > 8192 || draft.goal.trim().is_empty() {
            return Err("请填写追问，长度不能超过 8192 字节。".into());
        }
        if [name, draft.intent.as_str()]
            .iter()
            .any(|s| s.len() > 256 || s.trim().is_empty() || s.chars().any(char::is_control))
        {
            return Err("请核对外部助手和任务方式。".into());
        }
        self.with_acp_history(thread, project, |tx| {
            let count: usize = tx
                .query_row(
                    "SELECT count(*) FROM acp_queue WHERE thread=? AND project IS ?",
                    params![thread, project],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if count >= LIMIT {
                return Err(format!("已有 {LIMIT} 条追问排队，请先处理其中一条。"));
            }
            // Compare the saved editor snapshot, including the target. A
            // second window may already have moved it or entered a new one.
            changed(tx.execute(
                "DELETE FROM acp_drafts WHERE thread=? AND project IS ? AND goal=? AND intent=?
                 AND connection_id=? AND attempted IS NULL",
                params![thread, project, draft.goal, draft.intent, connection_id],
            ))?;
            changed(tx.execute(
                "INSERT INTO acp_queue(thread,project,goal,intent,connection_id,name)
                 VALUES(?,?,?,?,?,?)",
                params![
                    thread,
                    project,
                    draft.goal,
                    draft.intent,
                    connection_id,
                    name
                ],
            ))?;
            Ok(Queued {
                id: tx.last_insert_rowid(),
                goal: draft.goal.clone(),
                intent: draft.intent.clone(),
                connection_id: connection_id.into(),
                name: name.into(),
                claimed: false,
            })
        })
    }

    pub(crate) fn claim_acp(
        &self,
        thread: i64,
        project: Option<&str>,
        item: &Queued,
    ) -> Result<()> {
        if item.claimed {
            return Err(STALE.into());
        }
        self.with_acp_history(thread, project, |tx| {
            changed(tx.execute(
                "UPDATE acp_queue SET claimed=1 WHERE thread=?1 AND project IS ?2 AND id=?3
                 AND goal=?4 AND intent=?5 AND connection_id=?6 AND name=?7 AND claimed=0
                 AND id=(SELECT min(id) FROM acp_queue WHERE thread=?1 AND project IS ?2)",
                params![
                    thread,
                    project,
                    item.id,
                    item.goal,
                    item.intent,
                    item.connection_id,
                    item.name
                ],
            ))
        })
    }

    /// Only release if launch is known not to have started. Reopening the
    /// database cannot establish that, so claims never expire automatically.
    pub(crate) fn release_acp(&self, thread: i64, project: Option<&str>, id: i64) -> Result<()> {
        self.with_acp_history(thread, project, |tx| {
            changed(tx.execute(
                "UPDATE acp_queue SET claimed=0 WHERE thread=? AND project IS ? AND id=? AND claimed=1",
                params![thread, project, id],
            ))
        })
    }

    pub(crate) fn remove_acp(
        &self,
        thread: i64,
        project: Option<&str>,
        item: &Queued,
    ) -> Result<()> {
        self.with_acp_history(thread, project, |tx| delete(tx, thread, project, item))
    }

    /// Explicit user action. Restore only the question, intent and recipient
    /// hint. A draft entered since the queue was displayed always wins.
    pub(crate) fn take_acp(&self, thread: i64, project: Option<&str>, item: &Queued) -> Result<()> {
        self.with_acp_history(thread, project, |tx| {
            delete(tx, thread, project, item)?;
            let inserted = tx
                .execute(
                    "INSERT INTO acp_drafts(thread,project,goal,intent,connection_id)
                 VALUES(?,?,?,?,?) ON CONFLICT DO NOTHING",
                    params![thread, project, item.goal, item.intent, item.connection_id],
                )
                .map_err(db_error)?;
            if inserted != 1 {
                return Err("输入框里还有草稿，请先处理后再取回追问。".into());
            }
            Ok(())
        })
    }
}
