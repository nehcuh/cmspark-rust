use super::*;

fn check_id(id: &str) -> Result<()> {
    if !valid_thread_id(id) {
        return Err("invalid_thread_id".into());
    }
    Ok(())
}

pub struct Turn {
    pub thread: String,
    pub row: i64,
    pub user: Value,
    pub reply: String,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Recent {
    pub row: i64,
    pub thread: String,
    pub title: String,
    pub updated: i64,
    pub project: Option<String>,
    pub folder: Option<String>,
    pub tag: Option<String>,
    last_line: i64,
    project_id: Option<String>,
    // A binding can change without touching the title or activity time.
    // Keep only a digest, never pass the settings themselves to the view.
    metadata_digest: Vec<u8>,
}

#[derive(PartialEq, Eq, Hash)]
pub(crate) enum QuickTarget {
    Chat(String),
    Workspace(&'static str),
}

impl QuickTarget {
    pub(crate) fn reply(self) -> Result<String> {
        match self {
            Self::Chat(id) => Ok(id),
            Self::Workspace(reason) => Err(reason.into()),
        }
    }
}

const THREAD_SELECT: &str =
    "SELECT t.id,h.public_id,t.title,h.created,t.updated,h.trashed,h.metadata,t.pinned,
(SELECT count(*) FROM lines WHERE thread=t.id),
(SELECT substr(body,1,120) FROM lines WHERE thread=t.id AND body<>'' ORDER BY id DESC LIMIT 1)
,p.public_id,w.run,w.label,w.paused,w.released,b.project_id,ap.pack,ap.snapshot,(SELECT pack FROM expert_use WHERE child=t.id)
FROM threads t JOIN host_threads h ON t.id=h.thread
LEFT JOIN native_workers w ON w.child=t.id LEFT JOIN host_threads p ON p.thread=w.parent
LEFT JOIN project_bindings b ON b.thread=t.id
LEFT JOIN active_packs ap ON ap.thread=t.id
WHERE t.archived=0 AND (w.child IS NULL OR (p.trashed IS NULL AND EXISTS(SELECT 1 FROM threads a WHERE a.id=p.thread AND a.archived=0)))";

fn row_value(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let data: String = r.get(6)?;
    let mut row = json!({
        "execution_policy":"default","id":r.get::<_,String>(1)?,"alias":r.get::<_,String>(2)?,
        "created_at":iso(r.get(3)?),"updated_at":iso(r.get(4)?),
        "pinned":r.get::<_,bool>(7)?,"message_count":r.get::<_,i64>(8)?,
        "preview":r.get::<_,Option<String>>(9)?.unwrap_or_default(),
        "config_override":{},"digest":null,"tool_whitelist":null,"pinned_tabs":[],"active_skill_ids":[],
        "active_knowledge_ids":[],"skill_selection_mode":"auto","knowledge_selection_mode":"auto",
        "mcp_selection_mode":"auto","active_mcp_server_ids":[],"mission_board":null,"board_mode":false
    });
    let metadata = serde_json::from_str::<serde_json::Map<String, Value>>(&data)
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    row.as_object_mut().unwrap().extend(metadata);
    row["project_id"] = json!(r.get::<_, Option<String>>(15)?);
    if let Some(pack) = r.get::<_, Option<String>>(16)? {
        crate::store::packs::project(&mut row, pack, r.get(17)?)?;
    }
    if let Some(stamp) = r.get::<_, Option<i64>>(5)? {
        row["trashed_at"] = json!(iso(stamp));
    }
    if let Some(parent) = r.get::<_, Option<String>>(10)? {
        row["mission_pack_id"] = json!(r.get::<_, Option<String>>(18)?);
        row["agent_role"] = json!("worker");
        row["parent_thread_id"] = json!(parent);
        row["orchestrator_run_id"] = json!(r.get::<_, String>(11)?);
        row["worker_role_label"] = json!(r.get::<_, String>(12)?);
        row["paused"] = json!(r.get::<_, bool>(13)?);
        row["worker_released_at"] = json!(r.get::<_, Option<i64>>(14)?.map(iso));
    }
    Ok(row)
}

impl Store {
    /// Activity order is independent of the main window's pins and search.
    /// One extra row tells us if there is another page. Never search bodies.
    pub(crate) fn quick_recent(&self, query: &str, page: usize) -> Result<(Vec<Recent>, bool)> {
        const PAGE: usize = 5;
        let offset = page
            .checked_mul(PAGE)
            .and_then(|n| i64::try_from(n).ok())
            .ok_or("无效页码")?;
        let query = ThreadLookup::list_query(query);
        if query.len() > 512 || query.contains('\0') {
            return Err("请缩短搜索词".into());
        }
        let lookup = ThreadLookup::new(query);
        let mut stmt = self
            .db
            .prepare(&format!(
                "WITH recent AS (
             SELECT h.public_id,t.title,t.updated,t.id,
               CASE WHEN p.archived_at IS NULL THEN p.name ELSE p.name || '（已归档）' END AS project,
               json_extract(h.metadata,'$.topic_folder') AS folder,
               (SELECT value FROM json_each(h.metadata,'$.user_tags')
                WHERE type='text' AND (?1='' OR instr(lower(value),lower(?1))>0) LIMIT 1) AS tag,
               (SELECT max(id) FROM lines WHERE thread=t.id) AS last_line,
               b.project_id
             FROM threads t JOIN host_threads h ON t.id=h.thread
             LEFT JOIN project_bindings b ON b.thread=t.id
             LEFT JOIN projects p ON p.id=b.project_id
             WHERE t.archived=0 AND h.trashed IS NULL
               AND NOT EXISTS(SELECT 1 FROM native_workers w WHERE w.child=t.id)
            )
            SELECT recent.*, (SELECT metadata FROM host_threads WHERE thread=recent.id), {} AS id_rank
            FROM recent WHERE last_line IS NOT NULL AND (
                ?1='' OR id_rank>0 OR instr(lower(title),lower(?1))>0 OR instr(lower(project),lower(?1))>0
                OR instr(lower(folder),lower(?1))>0 OR tag IS NOT NULL)
            ORDER BY id_rank DESC,updated DESC,id DESC LIMIT ?2 OFFSET ?5",
                ThreadLookup::SQL
            ))
            .map_err(db_error)?;
        let mut rows: Vec<Recent> = stmt
            .query_map(
                params![query, PAGE + 1, lookup.id, lookup.prefix, offset],
                |r| {
                    Ok(Recent {
                        thread: r.get(0)?,
                        title: r.get(1)?,
                        updated: r.get(2)?,
                        row: r.get(3)?,
                        project: r.get(4)?,
                        folder: r.get(5)?,
                        tag: r.get(6)?,
                        last_line: r.get(7)?,
                        project_id: r.get(8)?,
                        metadata_digest: ring::digest::digest(
                            &ring::digest::SHA256,
                            r.get::<_, String>(9)?.as_bytes(),
                        )
                        .as_ref()
                        .to_vec(),
                    })
                },
            )
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)?;
        let more = rows.len() > PAGE;
        rows.truncate(PAGE);
        Ok((rows, more))
    }

    #[cfg(test)]
    pub(crate) fn quick_tail(&self, thread: &str) -> Result<String> {
        self.quick_target(thread)?.reply()
    }

    /// Projects group conversations without injecting context. Only local,
    /// one-shot attachments are safe to follow up outside the owning panel.
    pub(crate) fn quick_target(&self, thread: &str) -> Result<QuickTarget> {
        let id = self.host_id(thread, false).map_err(|_| "对话已移除")?;
        if self.ticket_for(id).is_some() {
            return Err("任务进行中".into());
        }
        if let Some(reason) = self.quick_restriction(id)? {
            return Ok(QuickTarget::Workspace(reason));
        }
        self.last_message_id(id)?
            .map(QuickTarget::Chat)
            .ok_or_else(|| "暂无消息".into())
    }

    // An empty panel thread can transfer its editor, but cannot serve as a
    // history entry. Both paths must check bindings and existing drafts.
    pub(in crate::store) fn quick_restriction(&self, id: i64) -> Result<Option<&'static str>> {
        if self.ensure_parent_removable(id).is_err() {
            return Err("任务进行中".into());
        }
        let row = self.host_row(id)?;
        if row["config_override"] != json!({}) {
            return Ok(Some("已绑定模型"));
        }
        if !row["mission_pack_id"].is_null() || self.pack_prefix(id)?.is_some() {
            return Ok(Some("已用模板"));
        }
        if row["execution_policy"] != "default"
            || row["board_mode"] == true
            || !row["mission_board"].is_null()
            || row["loop_state"]["status"] == "active"
            || !row["tool_whitelist"].is_null()
            || !self.board(id)?.is_null()
        {
            return Ok(Some("任务会话"));
        }
        if Self::has_pinned_text(&row) || self.needs_panel(id, &row)? {
            return Ok(Some("已关联资料"));
        }
        if self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM drafts WHERE thread=? AND body<>'')",
                [id],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_error)?
        {
            return Ok(Some("主窗口有草稿"));
        }
        Ok(None)
    }

    pub(crate) fn has_pinned_text(row: &Value) -> bool {
        ["active_skill_ids", "active_knowledge_ids"]
            .iter()
            .any(|k| row[*k].as_array().is_none_or(|a| !a.is_empty()))
    }
    pub(crate) fn needs_panel(&self, id: i64, row: &Value) -> Result<bool> {
        Ok(["active_mcp_server_ids", "pinned_tabs"]
            .iter()
            .any(|k| row[*k].as_array().is_none_or(|a| !a.is_empty()))
            || [
                "knowledge_selection_mode",
                "skill_selection_mode",
                "mcp_selection_mode",
            ]
            .iter()
            .any(|k| row[*k] == "all")
            || self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM host_files f JOIN host_messages m ON f.line=m.line
                WHERE m.thread=? AND (m.submission IS NOT NULL OR length(f.digest)<>70
                   OR substr(f.digest,1,6)<>'quick:' OR substr(f.digest,7) GLOB '*[^a-f0-9]*'))",
                    [id],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_error)?)
    }

    pub fn host_id(&self, id: &str, trash: bool) -> Result<i64> {
        check_id(id)?;
        self.db.query_row("SELECT h.thread FROM host_threads h JOIN threads t ON t.id=h.thread WHERE h.public_id=? AND archived=0 AND (? OR h.trashed IS NULL)
              AND NOT EXISTS(SELECT 1 FROM native_workers w JOIN threads a ON a.id=w.parent JOIN host_threads p ON p.thread=w.parent WHERE w.child=h.thread AND (w.released IS NOT NULL OR p.trashed IS NOT NULL OR a.archived<>0))",params![id,trash],|r|r.get(0)).optional().map_err(db_error)?.ok_or_else(||"thread_not_found".into())
    }
    pub fn host_row(&self, id: i64) -> Result<Value> {
        self.db
            .query_row(&format!("{THREAD_SELECT} AND t.id=?"), [id], row_value)
            .map_err(db_error)
    }
    pub fn host_list(&self, m: &Value) -> Result<Value> {
        let trash = m["only_trashed"] == true;
        let all = trash || m["include_trashed"] == true;
        let mut stmt=self.db.prepare(&format!("{THREAD_SELECT} AND w.released IS NULL AND (?1 OR h.trashed IS NULL) AND (NOT ?2 OR h.trashed IS NOT NULL) ORDER BY t.pinned DESC,t.updated DESC,t.id DESC")).map_err(db_error)?;
        let rows = stmt
            .query_map([all, trash], row_value)
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        let count: i64 = self
            .db
            .query_row(
                &format!("SELECT count(*) FROM ({THREAD_SELECT} AND w.released IS NULL AND h.trashed IS NOT NULL)"),
                [],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        Ok(
            json!({"type":"thread.list","threads":rows,"trash_count":count,"include_trashed":all,"only_trashed":trash,"list_scope":if trash{"trash"}else if all{"all"}else{"active"}}),
        )
    }
    pub fn host_search_rows(&self) -> Result<Vec<Value>> {
        // Search and preview have separate disclosure scopes. Search never reads the transcript.
        let mut stmt = self
            .db
            .prepare(
                "SELECT h.public_id,t.title,t.updated,json_extract(h.metadata,'$.digest')
             FROM threads t JOIN host_threads h ON h.thread=t.id
             WHERE t.archived=0 AND h.trashed IS NULL AND NOT EXISTS(SELECT 1 FROM native_workers w WHERE w.child=t.id) ORDER BY t.updated DESC,t.id DESC",
            )
            .map_err(db_error)?;
        stmt.query_map([], |r| {
            let mut row = json!({"id":r.get::<_,String>(0)?,"alias":r.get::<_,String>(1)?,"updated_at":iso(r.get(2)?)});
            if let Some(raw) = r.get::<_,Option<String>>(3)? {
                row["digest"] = serde_json::from_str(&raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
            }
            Ok(row)
        }).map_err(db_error)?.collect::<rusqlite::Result<_>>().map_err(db_error)
    }
    /// References use the same bounded, redacted preview as thread.peek. Never
    /// trust display titles or excerpts supplied by the sender.
    pub fn host_preview(&self, public: &str) -> Result<Value> {
        let id = self.host_id(public, false)?;
        crate::store::host_search::peek(&self.host_row(id)?, &self.preview_messages(id)?)
    }
    pub(super) fn preview_messages(&self, id: i64) -> Result<Vec<Value>> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT user,body FROM lines WHERE thread=? AND state='' ORDER BY id DESC LIMIT 8",
            )
            .map_err(db_error)?;
        let mut messages=stmt.query_map([id],|r|Ok(json!({"role":if r.get::<_,bool>(0)?{"user"}else{"assistant"},"content":r.get::<_,String>(1)?}))).map_err(db_error)?.collect::<rusqlite::Result<Vec<Value>>>().map_err(db_error)?;
        messages.reverse();
        Ok(messages)
    }
    pub fn host_history(&self, id: i64) -> Result<Value> {
        let row = self.host_row(id)?;
        let run = self.runs.iter().find(|r| r.thread == id);
        let mut stmt=self.db.prepare("SELECT m.public_id,l.user,l.body,m.created,l.state,m.submission,l.id FROM lines l JOIN host_messages m ON l.id=m.line WHERE l.thread=? ORDER BY l.id").map_err(db_error)?;
        let mut messages = vec![];
        let mut rows = stmt.query([id]).map_err(db_error)?;
        let mut size = 0usize;
        while let Some(r) = rows.next().map_err(db_error)? {
            let line: i64 = r.get(6).map_err(db_error)?;
            let body = if let Some(active) = run.filter(|a| a.row == line) {
                active.body.clone()
            } else {
                r.get::<_, String>(2).map_err(db_error)?
            };
            size += body.len() + 192;
            if size > 8 * 1024 * 1024 {
                return Err("history_too_large".into());
            }
            let state: String = r.get(4).map_err(db_error)?;
            let mut msg = json!({"id":r.get::<_,String>(0).map_err(db_error)?,"thread_id":row["id"],
              "role": if r.get::<_,bool>(1).map_err(db_error)?{"user"}else{"assistant"},
              "content":body,"created_at":iso(r.get(3).map_err(db_error)?)});
            if let Some(s) = r.get::<_, Option<String>>(5).map_err(db_error)? {
                msg["client_message_id"] = json!(s);
            }
            if state == "live" && run.is_none_or(|r| r.row != line) {
                msg["interrupted"] = json!(true);
                msg["error"] = json!(crate::store::UNSAVED_STOP);
            } else if !state.is_empty() && state != "live" {
                msg["interrupted"] = json!(true);
                msg["error"] = json!(state);
            }
            messages.push(msg);
        }
        Ok(
            json!({"type":"thread.messages","thread_id":row["id"],"project_id":row["project_id"],"messages":messages,"trashed": !row["trashed_at"].is_null(),
            "active_skill_ids":row["active_skill_ids"],"active_knowledge_ids":row["active_knowledge_ids"],
            "run_status":if run.is_some(){"llm"}else{"idle"},"pending_tools":[]}),
        )
    }
    pub fn ticket_for(&self, id: i64) -> Option<u64> {
        self.runs.iter().find(|r| r.thread == id).map(|r| r.ticket)
    }
    pub fn host_turn(&self, ticket: u64) -> Result<Turn> {
        let active = self
            .runs
            .iter()
            .find(|r| r.ticket == ticket)
            .ok_or("stale_ticket")?;
        let thread = self.public_id(active.thread)?;
        self.db.query_row("SELECT m.public_id,l.body,m.created,m.submission,(SELECT public_id FROM host_messages WHERE line=?1) FROM host_messages m JOIN lines l ON m.line=l.id WHERE l.thread=?2 AND l.id<?1 AND l.user=1 ORDER BY l.id DESC LIMIT 1",params![active.row,active.thread],|r|{
            let mut user=json!({"type":"chat.user","thread_id":thread,"message_id":r.get::<_,String>(0)?,"content":r.get::<_,String>(1)?,"created_at":iso(r.get(2)?)});
            if let Some(s)=r.get::<_,Option<String>>(3)? {user["client_message_id"]=json!(s);}
            Ok(Turn{thread,row:active.thread,user,reply:r.get(4)?})
        }).map_err(db_error)
    }
    pub fn host_reply(&self, turn: &Turn) -> Result<String> {
        self.db.query_row("SELECT body FROM lines l JOIN host_messages m ON l.id=m.line WHERE m.public_id=? AND l.thread=? AND l.state='' AND l.user=0",params![turn.reply,turn.row],|r|r.get(0)).map_err(db_error)
    }
    pub fn live_tickets(&self) -> Vec<u64> {
        self.runs.iter().map(|r| r.ticket).collect()
    }
    pub fn last_message_id(&self, id: i64) -> Result<Option<String>> {
        // Only a truly empty transcript returns None. If the last line lost
        // its mapping, reading NULL as String fails instead of returning an
        // older ID that could incorrectly validate a stale editor.
        self.db
            .query_row(
                "SELECT m.public_id FROM lines l LEFT JOIN host_messages m
                 ON m.line=l.id AND m.thread=l.thread
                 WHERE l.thread=? ORDER BY l.id DESC LIMIT 1",
                [id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)
    }
    pub(crate) fn has_upload_receipt(&self, id: i64, key: &str) -> Result<bool> {
        self.db.query_row("SELECT EXISTS (SELECT 1 FROM host_messages m JOIN host_files f ON f.line=m.line WHERE m.thread=? AND m.submission=?)",params![id,key],|r|r.get(0)).map_err(db_error)
    }
    pub fn host_replay(
        &self,
        id: i64,
        client: &str,
        body: &str,
        digest: Option<&str>,
    ) -> Result<bool> {
        if self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM retired_submissions WHERE thread=? AND submission=?)",
                params![id, client],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_error)?
        {
            return Err("submission_superseded".into());
        }
        let old:Option<(String,Option<String>)>=self.db.query_row("SELECT body,f.digest FROM lines l JOIN host_messages m ON l.id=m.line LEFT JOIN host_files f ON f.line=l.id WHERE m.thread=? AND m.submission=?",params![id,client],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(db_error)?;
        match old {
            Some((s, d)) if s != body || d.as_deref() != digest => {
                Err("client_message_conflict".into())
            }
            Some(_) => Ok(true),
            None => Ok(false),
        }
    }
    pub fn host_begin(
        &mut self,
        id: i64,
        body: &str,
        client: Option<&str>,
        digest: Option<&str>,
    ) -> Result<Request> {
        if id <= 0 {
            return Err("thread_not_found".into());
        }
        self.begin_for(
            id,
            body,
            false,
            Submission {
                client,
                attachment: digest,
                ..Submission::default()
            },
            false,
            None,
        )
    }
    pub fn host_regenerate(
        &mut self,
        id: i64,
        message: &str,
        edit: Option<&Value>,
    ) -> Result<Request> {
        let (row,body,user):(i64,String,bool)=self.db.query_row(
            "SELECT u.id,u.body,l.user FROM lines l JOIN host_messages m ON l.id=m.line JOIN lines u ON u.thread=l.thread AND u.user=1 AND u.id<=l.id WHERE m.public_id=? AND l.thread=? ORDER BY u.id DESC LIMIT 1",
            params![message,id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(db_error)?.ok_or("message_not_found")?;
        let selected = match edit.filter(|v| !v.is_null()) {
            None => body.as_str(),
            Some(v) if user => v.as_str().ok_or("invalid_edit")?,
            _ => return Err("cannot_edit_reply".into()),
        };
        self.begin_for(id, selected, false, Submission::default(), false, Some(row))
    }
    pub fn host_create(&self, m: &Value) -> Result<Value> {
        let alias = title(&m["alias"])?;
        let custom = self.panel_model(&m["config_override"])?.is_some();
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let id = Self::insert_thread(&tx, &alias, Local::now().timestamp_millis())?;
        if let Some(public) = m.get("id") {
            let public = public.as_str().ok_or("invalid_thread_id")?;
            check_id(public)?;
            tx.execute(
                "UPDATE host_threads SET public_id=? WHERE thread=?",
                params![public, id],
            )
            .map_err(|_| "duplicate_thread_id")?;
        }
        if custom {
            self.write_host_update(
                id,
                &json!({"updates":{"config_override":m["config_override"]}}),
            )?;
        }
        let row = self.host_row(id)?;
        tx.commit().map_err(db_error)?;
        Ok(json!({"type":"thread.created","thread":row}))
    }
    // Only a local transition can persist progress or execution policy.
    pub(crate) fn save_loop(
        &self,
        id: i64,
        task: &crate::store::task_loop::TaskLoop,
        readonly: bool,
    ) -> Result<()> {
        let snapshot = task.snapshot();
        if readonly && task.active() {
            return Err("loop_off".into());
        }
        let sql = "UPDATE host_threads SET metadata=json_set(metadata,
            '$.execution_policy',?1,'$.loop_state',json(?2),'$.run_progress',json(?3))
            WHERE thread=?4 AND trashed IS NULL";
        changed_thread(self.db.execute(
            sql,
            params![
                if readonly { "plan_readonly" } else { "default" },
                snapshot["loop_state"].to_string(),
                snapshot["run_progress"].to_string(),
                id
            ],
        ))
    }
    pub fn host_update(&self, id: i64, m: &Value) -> Result<Value> {
        if self.worker_parent(id)?.is_some() {
            return Err("WORKER_READ_ONLY".into());
        }
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let reply = self.write_host_update(id, m)?;
        tx.commit().map_err(db_error)?;
        Ok(reply)
    }
    pub(crate) fn write_host_update(&self, id: i64, m: &Value) -> Result<Value> {
        if self.db.is_autocommit() {
            return Err("transaction_required".into());
        }
        let updates = m["updates"]
            .as_object()
            .filter(|o| !o.is_empty())
            .ok_or("invalid_updates")?;
        let tx = &self.db;
        let raw: String = tx
            .query_row(
                "SELECT metadata FROM host_threads WHERE thread=? AND trashed IS NULL",
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        let mut meta: Value = serde_json::from_str(&raw).map_err(|_| "invalid_thread")?;
        if let Some(scope) = m.get("expected_knowledge_scope") {
            let current = self.host_row(id)?;
            if updates.len() != 1
                || m["updates"]["knowledge_selection_mode"] != "manual"
                || scope["mode"] != current["knowledge_selection_mode"]
                || scope["selected"] != current["active_knowledge_ids"]
            {
                return Err("STALE_KNOWLEDGE_SCOPE".into());
            }
        }
        for (key, v) in updates {
            let valid = match key.as_str() {
                "alias" if v.is_string() => {
                    changed_thread(tx.execute(
                        "UPDATE threads SET title=? WHERE id=?",
                        params![title(v)?, id],
                    ))?;
                    continue;
                }
                "tool_whitelist" if v.is_null() => true,
                "tool_whitelist"
                | "user_tags"
                | "active_skill_ids"
                | "active_mcp_server_ids"
                | "active_knowledge_ids" => v.as_array().is_some_and(|a| {
                    a.len() <= 256
                        && a.iter()
                            .all(|i| i.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 256))
                }),
                "pinned_tabs" => v
                    .as_array()
                    .is_some_and(|a| a.len() <= 100 && a.iter().all(|i| i.as_u64().is_some())),
                "skill_selection_mode" | "knowledge_selection_mode" | "mcp_selection_mode" => {
                    matches!(v.as_str(), Some("auto" | "manual" | "all"))
                }
                "knowledge_smart_match" | "knowledge_route_by_group" => v.is_boolean(),
                "topic_folder" => v.is_null() || v.as_str().is_some_and(|s| s.len() <= 256),
                "config_override" => {
                    self.panel_model(v)?;
                    true
                }
                _ => false,
            };
            if !valid {
                return Err("unsupported_thread_setting".into());
            }
            meta[key] = v.clone();
        }
        let encoded = meta.to_string();
        if encoded.len() > 65536 {
            return Err("metadata_too_large".into());
        }
        changed_thread(tx.execute(
            "UPDATE host_threads SET metadata=? WHERE thread=?",
            params![encoded, id],
        ))?;
        let row = self.host_row(id)?;
        Ok(json!({"type":"thread.updated","thread":row}))
    }

    pub fn host_remove(&self, public: &str, mode: &str, only_empty: bool) -> Result<Value> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let reply = self.write_remove(public, mode, only_empty)?;
        tx.commit().map_err(db_error)?;
        Ok(reply)
    }
    pub(super) fn write_remove(&self, public: &str, mode: &str, only_empty: bool) -> Result<Value> {
        if self.db.is_autocommit() {
            return Err("transaction_required".into());
        }
        let id = self.host_id(public, true)?;
        self.ensure_parent_removable(id)?;
        if self.ticket_for(id).is_some() {
            return Err("thread_busy".into());
        }
        let tx = &self.db;
        if only_empty && (mode!="hard" || tx.query_row("SELECT EXISTS(SELECT 1 FROM lines WHERE thread=?1 UNION ALL SELECT 1 FROM drafts WHERE thread=?1 AND body<>'')",[id],|r|r.get::<_,bool>(0)).map_err(db_error)?) {return Err("not_empty".into());}
        let reply = match mode {
            "hard" => {
                tx.execute("DELETE FROM drafts WHERE thread=?", [id])
                    .map_err(db_error)?;
                changed_thread(tx.execute("DELETE FROM threads WHERE id=?", [id]))?;
                json!({"type":"thread.deleted","thread_id":public,"mode":"hard"})
            }
            "trash" => {
                changed_thread(tx.execute(
                    "UPDATE host_threads SET trashed=COALESCE(trashed,?) WHERE thread=?",
                    params![Local::now().timestamp_millis(), id],
                ))?;
                json!({"type":"thread.trashed","thread_id":public,"thread":self.host_row(id)?,"mode":"trash"})
            }
            "restore" => {
                changed_thread(tx.execute(
                    "UPDATE host_threads SET trashed=NULL WHERE thread=? AND trashed IS NOT NULL",
                    [id],
                ))?;
                json!({"type":"thread.updated","thread":self.host_row(id)?})
            }
            _ => return Err("invalid_mode".into()),
        };
        Ok(reply)
    }

    pub fn host_fork(&self, source: i64, m: &Value) -> Result<Value> {
        if self.worker_parent(source)?.is_some() {
            return Err("WORKER_READ_ONLY".into());
        }
        let through = m["message_id"].as_str().ok_or("missing_message")?;
        if self.ticket_for(source).is_some() {
            return Err("thread_busy".into());
        }
        let op = m
            .get("operation_id")
            .map(|v| {
                v.as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                    .ok_or("invalid_operation_id")
            })
            .transpose()?;
        let alias = title(&m["alias"])?;
        let origin = format!("{source}/{through}/{alias}");
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let existing = tx
            .query_row(
                "SELECT thread,fork_origin FROM host_threads WHERE fork_key=?",
                [op],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(db_error)?;
        let id = if let Some((id, key)) = existing {
            if key != origin {
                return Err("operation_conflict".into());
            }
            id
        } else {
            let last:i64=tx.query_row("SELECT l.id FROM lines l JOIN host_messages h ON l.id=h.line WHERE l.thread=? AND h.public_id=? AND l.user=0 AND l.state=''",params![source,through],|r|r.get(0)).optional().map_err(db_error)?.ok_or("invalid_fork_point")?;
            let excluded = reviews::fork_exclusions(&tx, source, last)?;
            tx.execute("INSERT INTO threads(title,updated) SELECT COALESCE(NULLIF(?,''),title),? FROM threads WHERE id=?",params![alias,Local::now().timestamp_millis(),source]).map_err(db_error)?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "UPDATE host_threads SET fork_key=?,fork_origin=?,metadata=(SELECT json_remove(metadata,'$.loop_state','$.run_progress','$.digest','$.orchestrator_run_id','$.agent_role','$.board_mode') FROM host_threads WHERE thread=?) WHERE thread=?",
                params![op, origin, source,id],
            )
            .map_err(db_error)?;
            tx.execute("INSERT INTO lines(thread,user,body,state) SELECT ?,user,body,state FROM lines WHERE thread=? AND id<=? AND id NOT IN (SELECT value FROM json_each(?)) ORDER BY id",params![id,source,last,excluded]).map_err(db_error)?;
            tx.execute("INSERT INTO active_packs(thread,pack,snapshot) SELECT ?,pack,snapshot FROM active_packs WHERE thread=?",
                params![id,source]).map_err(db_error)?;
            // A fork copies replay restrictions, never an authorization. Map
            // rows after excluding local review notices from the transcript.
            for copy in [
                "INSERT INTO host_files(line,digest) SELECT copy.id,f.digest FROM old JOIN host_files f ON f.line=old.id JOIN copy USING(n)",
                "INSERT INTO desktop_web_turns(line) SELECT copy.id FROM old JOIN desktop_web_turns w ON w.line=old.id JOIN copy USING(n)",
                "INSERT INTO desktop_app_turns(line) SELECT copy.id FROM old JOIN desktop_app_turns a ON a.line=old.id JOIN copy USING(n)",
            ] {
                tx.execute(&format!(
                    "WITH old AS (SELECT id,row_number() OVER(ORDER BY id) n FROM lines WHERE thread=?1 AND id<=?2 AND id NOT IN (SELECT value FROM json_each(?4))),
                     copy AS (SELECT id,row_number() OVER(ORDER BY id) n FROM lines WHERE thread=?3)
                     {copy}"),
                    params![source,last,id,excluded]).map_err(db_error)?;
            }
            id
        };
        let mut reply = json!({"type":"thread.forked","thread":self.host_row(id)?,"messages":self.host_history(id)?["messages"]});
        if let Some(op) = op {
            reply["operation_id"] = json!(op);
        }
        tx.commit().map_err(db_error)?;
        Ok(reply)
    }
}
