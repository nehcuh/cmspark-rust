//! Message branches reuse the panel's ordered copy and replay restrictions.
//! A desktop branch brings only text and thread organization into a fresh chat.
use super::*;
#[cfg(test)]
mod tests;

const STALE: &str = "这条消息已变化或不在当前对话中，请刷新后重试。";

impl Store {
    /// Branching a question or editing either half of a turn opens that
    /// question as an unsent draft. Only an answer can close a history pair.
    /// The caller saves its current editor first, and switches after commit.
    pub(crate) fn branch_message(&self, source: i64, line: i64, edit: bool) -> Result<i64> {
        if self.worker_parent(source)?.is_some() {
            return Err("子任务记录仅供复核，请在父对话分叉。".into());
        }
        if self.ticket_for(source).is_some() {
            return Err("请等当前回复结束后再分叉。".into());
        }
        if self.is_stop_quarantined(source) {
            return Err("这段对话有尚未确认的操作，请核对后再分叉。".into());
        }
        self.ensure_pending_unresolved_clears_flushed()?;
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let (user, body, title, raw): (bool, String, String, String) = tx.query_row(
            "SELECT l.user,l.body,t.title,h.metadata FROM lines l JOIN threads t ON t.id=l.thread
             JOIN host_threads h ON h.thread=t.id WHERE l.thread=? AND l.id=?
             AND t.archived=0 AND h.trashed IS NULL AND l.state=''
             AND NOT EXISTS(SELECT 1 FROM lines live WHERE live.thread=t.id AND live.state='live')",
            params![source,line],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))
        ).optional().map_err(db_error)?.ok_or(STALE)?;
        if body.trim().is_empty()
            || (self.selected == source
                && !self.lines.iter().any(|l| {
                    l.id == line && l.user == user && l.body == body && l.state.is_empty()
                }))
        {
            return Err(STALE.into());
        }
        // Compute exclusions against the clicked row, not the preceding
        // answer. It can be the first question after a fleet task boundary.
        let excluded = reviews::fork_exclusions(&tx, source, line).map_err(|e| {
            if e == "invalid_fork_point" {
                "请选择对话中的提问或回答，不能从任务通知分叉。".to_owned()
            } else {
                e
            }
        })?;
        let draft = if user || edit {
            let (question, text, attachment): (i64,String,bool) = tx.query_row(
                "SELECT l.id,l.body,f.line IS NOT NULL FROM lines l LEFT JOIN host_files f ON f.line=l.id
                 WHERE l.thread=? AND l.id<=? AND l.user=1 ORDER BY l.id DESC LIMIT 1",
                params![source,line],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))
            ).optional().map_err(db_error)?.ok_or(STALE)?;
            let (reply, state, task_window): (i64, String, bool) = tx
                .query_row(
                    "SELECT l.id,l.state,w.line IS NOT NULL FROM lines l
                 LEFT JOIN desktop_task_window_turns w ON w.line=l.id
                 WHERE l.thread=?1 AND l.id=(SELECT MIN(id) FROM lines WHERE thread=?1 AND id>?2)
                 AND l.user=0",
                    params![source, question],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(db_error)?
                .ok_or(STALE)?;
            if (!user && reply != line)
                || (self.selected == source
                    && !self.lines.windows(2).any(|p| {
                        p[0].id == question
                            && p[0].user
                            && p[0].body == text
                            && p[1].id == reply
                            && !p[1].user
                            && p[1].state == state
                    }))
            {
                return Err(STALE.into());
            }
            // Editing the user bubble must not bypass the same replay
            // protection as restoring an interrupted background action.
            if self.has_dispatched_or_uncertain_in_memory(reply)
                || Self::has_uncertain_operation_in(&tx, reply)?
                || (task_window
                    && !state.is_empty()
                    && !self
                        .task_window_progress(reply)
                        .is_ok_and(|p| !p.needs_review()))
            {
                return Err("此操作可能已执行。请先核对结果，再单独填写未完成的步骤。".into());
            }
            let prompt = if attachment {
                text.rsplit_once("\n📎 ")
                    .map_or(text.as_str(), |(body, _)| body)
            } else {
                text.as_str()
            };
            if prompt.trim().is_empty() {
                return Err("这条消息没有可编辑的文字，请重新选择附件。".into());
            }
            let taint = taints::read_line_taint(&tx, question)?;
            Some((question, prompt.to_owned(), taint.to_mask()))
        } else {
            None
        };
        let last = draft
            .as_ref()
            .map_or(line, |(question, ..)| question.saturating_sub(1));
        // Keep the identifying part first in the narrow history sidebar.
        // Never put a private prompt, attachment or response in the title.
        let ordinal:i64=tx.query_row(
            "SELECT COUNT(*) FROM lines WHERE thread=? AND id<=? AND user=1 AND id NOT IN (SELECT value FROM json_each(?))",
            params![source,line,&excluded], |r|r.get(0)
        ).map_err(db_error)?;
        let label = if user {
            format!("编辑第 {ordinal} 问")
        } else if edit {
            format!("重答第 {ordinal} 问")
        } else {
            format!("第 {ordinal} 问分支")
        };
        let base = if title.is_empty() {
            "新对话"
        } else {
            title.as_str()
        };
        let suffix = base.chars().take(164).collect::<String>();
        let mut title = format!("{label} · {suffix}");
        let mut siblings = tx
            .prepare(
                "SELECT t.title FROM host_threads h JOIN threads t ON h.thread=t.id
             WHERE h.fork_origin=?",
            )
            .map_err(db_error)?;
        let taken = siblings
            .query_map([format!("desktop/{source}/{line}")], |r| {
                r.get::<_, String>(0)
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<std::collections::HashSet<_>>>()
            .map_err(db_error)?;
        let mut n = 1;
        while taken.contains(&title) {
            n += 1;
            title = format!("{label} ({n}) · {suffix}");
        }
        drop(siblings);
        let id = Self::insert_thread(&tx, &title, Local::now().timestamp_millis())?;
        // Thread-level tool selection, pinned tabs and files, profile,
        // workflow and pack settings belong to the original conversation.
        let mut meta: serde_json::Map<String, Value> =
            serde_json::from_str(&raw).map_err(|_| STALE)?;
        meta.retain(|name, _| matches!(name.as_str(), "topic_folder" | "user_tags"));
        changed_thread(tx.execute(
            "UPDATE host_threads SET metadata=?,fork_origin=? WHERE thread=?",
            params![
                Value::Object(meta).to_string(),
                format!("desktop/{source}/{line}"),
                id
            ],
        ))?;
        if let Some((project,revision)) = tx.query_row(
            "SELECT b.project_id,s.revision FROM project_bindings b JOIN project_state s ON s.singleton=1 WHERE b.thread=?",
            [source],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?))
        ).optional().map_err(db_error)? {
            projects::bind_new(&tx,id,&project,revision)?;
        }
        copy_history(&tx, source, id, last, &excluded, draft.is_some())?;
        // A receipt still prevents automatic replay. An old attachment is
        // neither a binding to the panel nor a file available in this chat.
        tx.execute(
            "UPDATE host_files SET digest='branch:text-only' WHERE line IN (SELECT id FROM lines WHERE thread=?)",
            [id],
        ).map_err(db_error)?;
        if let Some((_, text, mask)) = draft {
            changed_thread(tx.execute(
                "INSERT INTO drafts(thread,body) VALUES(?,?)",
                params![id, text],
            ))?;
            changed_thread(tx.execute(
                "INSERT INTO draft_taints(thread,mask) VALUES(?,?)",
                params![id, mask],
            ))?;
            let valid: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM drafts d JOIN draft_taints t USING(thread)
                 WHERE d.thread=? AND d.body=? AND t.mask=?)",
                    params![id, text, mask],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if !valid {
                return Err("新分支草稿未保存，原对话未改动。".into());
            }
        }
        tx.commit().map_err(db_error)?;
        Ok(id)
    }
}

pub(super) fn copy_history(
    tx: &Connection,
    source: i64,
    id: i64,
    last: i64,
    excluded: &str,
    allow_empty: bool,
) -> Result<()> {
    let expected_lines: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM lines WHERE thread=? AND id<=? AND id NOT IN (SELECT value FROM json_each(?))",
            params![source, last, excluded],
            |r| r.get(0),
        )
        .map_err(db_error)?;
    let copied_lines = tx
        .execute(
            "INSERT INTO lines(thread,user,body,state) SELECT ?,user,body,state FROM lines WHERE thread=? AND id<=? AND id NOT IN (SELECT value FROM json_each(?)) ORDER BY id",
            params![id, source, last, excluded],
        )
        .map_err(db_error)?;
    let actual_lines: i64 = tx
        .query_row("SELECT COUNT(*) FROM lines WHERE thread=?", [id], |r| {
            r.get(0)
        })
        .map_err(db_error)?;
    if (!allow_empty && expected_lines <= 0)
        || copied_lines as i64 != expected_lines
        || actual_lines != expected_lines
    {
        return Err("复制对话历史行数校验失败，已回滚。".into());
    }
    tx.execute("INSERT OR IGNORE INTO thread_title_taints(thread,mask) SELECT ?,mask FROM thread_title_taints WHERE thread=?",
        params![id,source]).map_err(db_error)?;
    // A fork copies replay restrictions (including durable uncertainty
    // markers and unresolved dispatched side effects), never an
    // authorization. Map rows after excluding local review notices (P0-07).
    for copy in [
        "INSERT INTO host_files(line,digest) SELECT copy.id,f.digest FROM old JOIN host_files f ON f.line=old.id JOIN copy USING(n)",
        "INSERT INTO desktop_web_turns(line) SELECT copy.id FROM old JOIN desktop_web_turns w ON w.line=old.id JOIN copy USING(n)",
        "INSERT INTO desktop_task_window_turns(line) SELECT copy.id FROM old JOIN desktop_task_window_turns w ON w.line=old.id JOIN copy USING(n)",
        "INSERT INTO desktop_app_turns(line) SELECT copy.id FROM old JOIN desktop_app_turns a ON a.line=old.id JOIN copy USING(n)",
        "INSERT INTO public_query_turns(line) SELECT copy.id FROM old JOIN public_query_turns q ON q.line=old.id JOIN copy USING(n)",
        "INSERT INTO line_taints(line,mask) SELECT copy.id,COALESCE(t.mask,4) FROM old LEFT JOIN line_taints t ON t.line=old.id JOIN copy USING(n)",
        "INSERT OR IGNORE INTO uncertain_lines(line,created) SELECT copy.id,u.created FROM old JOIN uncertain_lines u ON u.line=old.id JOIN copy USING(n)",
        "INSERT OR IGNORE INTO uncertain_lines(line,created) SELECT copy.id,u.created FROM old JOIN operation_uncertain u ON u.line=old.id JOIN copy USING(n)",
        "INSERT OR IGNORE INTO uncertain_lines(line,created) SELECT copy.id,cast(unixepoch('subsec')*1000 AS INTEGER) FROM old JOIN operation_dispatched d ON d.line=old.id JOIN native_operations o ON o.id=d.operation_id JOIN copy USING(n) WHERE d.side_effect=1 AND (o.outcome IS NULL OR o.outcome<>'ok')",
    ] {
        tx.execute(&format!(
            "WITH old AS (SELECT id,row_number() OVER(ORDER BY id) n FROM lines WHERE thread=?1 AND id<=?2 AND id NOT IN (SELECT value FROM json_each(?4))),
             copy AS (SELECT id,row_number() OVER(ORDER BY id) n FROM lines WHERE thread=?3)
             {copy}"),
            params![source,last,id,excluded]).map_err(db_error)?;
    }
    let copied_taints: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM line_taints WHERE line IN (SELECT id FROM lines WHERE thread=?)",
            [id],
            |r| r.get(0),
        )
        .map_err(db_error)?;
    if copied_taints != expected_lines {
        return Err("复制对话来源分类行数校验失败，已回滚。".into());
    }
    Ok(())
}
