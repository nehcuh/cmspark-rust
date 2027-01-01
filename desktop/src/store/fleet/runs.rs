//! One writable board per conversation. Advancing moves the whole terminal
//! projection into read-only history, without moving or copying chat lines.
//! Child reports stay in their original journals under their immutable run.
use super::*;
#[cfg(test)]
mod tests;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS native_fleet_history(
            seq INTEGER PRIMARY KEY,
            owner INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            run TEXT UNIQUE NOT NULL,
            through_line INTEGER NOT NULL,
            board TEXT NOT NULL,
            plan TEXT,
            followup TEXT,
            source_mask INTEGER NOT NULL,
            worker_budget_used INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS by_fleet_owner ON native_fleet_history(owner,seq);",
    )
    .map_err(db_error)
}

pub(in crate::store) fn line_floor(db: &Connection, owner: i64) -> Result<i64> {
    db.query_row(
        "SELECT COALESCE((SELECT through_line FROM native_fleet_history
          WHERE owner=? ORDER BY seq DESC LIMIT 1),0)",
        [owner],
        |r| r.get(0),
    )
    .map_err(db_error)
}

impl Store {
    pub(crate) fn fleet_line_floor(&self, owner: i64) -> Result<i64> {
        line_floor(&self.db, owner)
    }

    // Capture the request that started planning, not a synthesis of step titles.
    // The complete original stays in its journal; previews are always redacted.
    pub(crate) fn fleet_goal(&self, owner: i64) -> Result<Option<String>> {
        let prompt: Option<String> = self.db.query_row(
            "SELECT body FROM lines WHERE thread=? AND id>? AND user=1 ORDER BY id DESC LIMIT 1",
            params![owner,self.fleet_line_floor(owner)?],
            |r| r.get(0),
        ).optional().map_err(db_error)?;
        Ok(prompt
            .filter(|s| !s.trim().is_empty())
            .map(|s| host_search::utf16_prefix(&visible_report(s.trim()), 4000).to_owned()))
    }

    pub(crate) fn fleet_run_id(&self, owner: i64) -> Result<Option<String>> {
        let board = self.board(owner)?;
        if board.is_null() {
            return Ok(None);
        }
        let id = self.board_run(owner, &board)?;
        if id != board["run_id"] {
            return Err("BOARD_CHANGED".into());
        }
        Ok(id.as_str().map(str::to_owned))
    }

    // A personal board may already have a run anchored by its first hint.
    // Adding a plan or worker to it must not change its identity.
    pub(super) fn bind_fleet_run(&self, owner: i64) -> Result<String> {
        if self.db.is_autocommit() {
            return Err("transaction_required".into());
        }
        let run = self
            .fleet_run_id(owner)?
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        changed_thread(self.db.execute(
           "UPDATE host_threads SET metadata=json_set(metadata,'$.orchestrator_run_id',?,
            '$.agent_role','orchestrator','$.board_mode',json('true')) WHERE thread=? AND trashed IS NULL",
           params![run,owner],
        ))?;
        Ok(run)
    }

    // The caller must also hold the panel lease and have no in-flight
    // approvals. Check durable state and the revision again in the savepoint.
    pub(crate) fn advance_fleet_run(&self, owner: i64, expected_revision: &str) -> Result<()> {
        let tx = self.savepoint("advance_fleet_run")?;
        self.ensure_parent_removable(owner)?;
        let parent = self.host_row(owner)?;
        if !parent["trashed_at"].is_null()
            || parent["loop_state"]["status"] == "active"
            || self.ticket_for(owner).is_some()
            || tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM lines WHERE thread=? AND state='live')",
                    [owner],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_error)?
        {
            return Err("BOARD_PENDING".into());
        }
        let board = self.board(owner)?;
        if !matches!(board["status"].as_str(), Some("completed" | "abandoned"))
            || self.board_revision(owner, &board) != expected_revision
            || self.board_run(owner, &board)? != board["run_id"]
        {
            return Err("BOARD_CHANGED".into());
        }
        let run = board["run_id"].as_str().ok_or("BOARD_NOT_OWNED")?;
        let mask = self.fleet_artifact_taints(owner)?.to_mask();
        changed_thread(tx.execute(
            "INSERT INTO native_fleet_history(owner,run,through_line,board,plan,followup,source_mask,worker_budget_used)
             SELECT b.owner,?2,COALESCE((SELECT MAX(id) FROM lines WHERE thread=b.owner),0),
                    ?3, p.data, f.choice, ?4, b.created
             FROM native_board b LEFT JOIN native_cooperation p ON p.owner=b.owner
             LEFT JOIN native_followup f ON f.owner=b.owner WHERE b.owner=?1",
            params![owner,run,board.to_string(),mask],
        ))?;
        // Preserve reports, approval evidence and collection cursors on their
        // original worker IDs. Released workers are invisible to all commands.
        tx.execute(
            "UPDATE native_workers SET released=?,paused=0 WHERE parent=? AND released IS NULL",
            params![Utc::now().timestamp_millis(), owner],
        )
        .map_err(db_error)?;
        for sql in [
            "DELETE FROM native_followup WHERE owner=?",
            "DELETE FROM native_cooperation WHERE owner=?",
            "DELETE FROM native_board WHERE owner=?",
            "DELETE FROM fleet_artifact_taints WHERE owner=?",
        ] {
            tx.execute(sql, [owner]).map_err(db_error)?;
        }
        changed_thread(tx.execute(
            "UPDATE host_threads SET metadata=json_set(
                json_remove(metadata,'$.orchestrator_run_id','$.agent_role','$.board_mode',
                    '$.loop_state','$.run_progress','$.digest'),
                '$.fleet_after_run_id',?1)
             WHERE thread=?2 AND trashed IS NULL",
            params![run, owner],
        ))?;
        self.clear_fleet_inputs(owner)?;
        tx.commit()
    }

    // Keep identity, drafts, chosen model, assistant prompt, taints and tool
    // restrictions. Clear per-chat references, including ones projected by
    // a template. Explicitly reapplying the original template can pin them
    // again. Never edit a template in the user's library.
    pub(in crate::store) fn clear_fleet_inputs(&self, owner: i64) -> Result<()> {
        if self.db.is_autocommit() {
            return Err("transaction_required".into());
        }
        changed_thread(self.db.execute(
            "UPDATE host_threads SET metadata=json_set(metadata,
                '$.knowledge_selection_mode','manual','$.active_knowledge_ids',json('[]'),
                '$.skill_selection_mode','manual','$.active_skill_ids',json('[]'),
                '$.mcp_selection_mode','manual','$.active_mcp_server_ids',json('[]'),
                '$.pinned_tabs',json('[]'))
             WHERE thread=? AND trashed IS NULL",
            [owner],
        ))?;
        self.db
            .execute(
                "UPDATE active_packs SET snapshot=json_set(snapshot,
                '$.knowledge_refs',json('[]'),'$.skill_refs',json('[]'),'$.mcp_servers',json('[]'))
             WHERE thread=?",
                [owner],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub(crate) fn fleet_history(&self, owner: i64) -> Result<Value> {
        let mut stmt = self.db.prepare(
            "SELECT run, COALESCE(json_extract(board,'$.goal'),json_extract(board,'$.completion.goal_summary'),
                         json_extract(board,'$.hints[0].text'), '未命名任务'),
                    json_extract(board,'$.status'),
                    COALESCE(json_extract(board,'$.completed_at'),json_extract(board,'$.abandoned_at')),
                    json_extract(plan,'$.id')
             FROM native_fleet_history WHERE owner=? ORDER BY seq DESC",
        ).map_err(db_error)?;
        let rows = stmt.query_map([owner], |r| {
            let goal:String = r.get(1)?;
            Ok(json!({"run_id":r.get::<_,String>(0)?,"goal":host_search::utf16_prefix(&goal,240),
                "status":r.get::<_,String>(2)?,"completed_at":r.get::<_,Option<String>>(3)?,
                "plan_id":r.get::<_,Option<String>>(4)?}))
        }).map_err(db_error)?.collect::<rusqlite::Result<Vec<_>>>().map_err(db_error)?;
        Ok(Value::Array(rows))
    }

    pub(crate) fn fleet_history_board(&self, owner: i64, run: &str) -> Result<Value> {
        let (data, plan, mask): (String, Option<String>, i64) = self
            .db
            .query_row(
                "SELECT board,json_extract(plan,'$.id'),source_mask FROM native_fleet_history
             WHERE owner=? AND run=?",
                params![owner, run],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_error)?
            .ok_or("BOARD_NOT_FOUND")?;
        let mut board: Value = serde_json::from_str(&data).map_err(|_| "BOARD_UNAVAILABLE")?;
        if board["run_id"] != run
            || !matches!(board["status"].as_str(), Some("completed" | "abandoned"))
        {
            return Err("BOARD_UNAVAILABLE".into());
        }
        let mut stmt=self.db.prepare(
            "SELECT h.public_id,w.label,w.collected IS NOT NULL,
             EXISTS(SELECT 1 FROM native_reports r WHERE r.thread=w.child AND r.state='' AND NOT r.blank)
             FROM native_workers w JOIN host_threads h ON h.thread=w.child
             WHERE w.parent=? AND w.run=? ORDER BY w.child"
        ).map_err(db_error)?;
        let workers=stmt.query_map(params![owner,run],|r|{
            let done=r.get::<_,bool>(3)?;
            Ok(json!({"worker_id":r.get::<_,String>(0)?,"label":visible_report(&r.get::<_,String>(1)?),
                "collected":r.get::<_,bool>(2)?,"status":if done{"completed"}else{"interrupted"}}))
        }).map_err(db_error)?.collect::<rusqlite::Result<Vec<_>>>().map_err(db_error)?;
        board["workers"] = Value::Array(workers);
        board["source_taints"] = json!(mask);
        board["plan_id"] = json!(plan);
        Ok(board)
    }
}
