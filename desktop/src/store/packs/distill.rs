//! Persist only local row ids and content seals for explicitly queued work.
//! Every drain requires a fresh gesture and a live desktop model grant.
use super::*;
use crate::store::host_search::{redact, utf16_prefix};
use chrono::{DateTime, Utc};

pub(crate) const CHANGED: &str = "对话或队列已变化，请重新核对后再归纳。";
pub(crate) const RESTART: &str = "队列只保留本机任务指针。未保存的草稿在关闭页面后丢失。";

#[derive(PartialEq)]
pub(crate) struct Source {
    pub public: String,
    pub text: String,
    pub indexed: bool,
    row: i64,
    seal: String,
}
pub(crate) fn seal(sources: &[Source]) -> String {
    revision(&json!(sources.iter().map(|s| &s.seal).collect::<Vec<_>>()))
}
fn include(row: &Value) -> bool {
    row["trashed_at"].is_null()
        && row["agent_role"].is_null()
        && row["mission_pack_id"] != "meeting-minutes"
        && row["meeting_id"].is_null()
}
impl Store {
    pub(crate) fn draft_source(&self, public: &str) -> Result<Source> {
        let row = self.host_id(public, false)?;
        let state = self.host_row(row)?;
        if !include(&state) {
            return Err("不能使用会议或协作会话归纳专家。".into());
        }
        let source = self.digest_source(public)?;
        let digest = &state["digest"];
        let indexed = source.indexed()
            && digest["tldr"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty());
        let text = if indexed {
            let mut lines = Vec::new();
            for v in std::iter::once(&digest["tldr"]).chain(
                ["tags", "bullets"]
                    .iter()
                    .flat_map(|k| digest[*k].as_array().into_iter().flatten()),
            ) {
                if let Some(s) = v.as_str() {
                    lines.push(redact(s).0);
                }
            }
            lines.join("\n")
        } else {
            let parts: Value = serde_json::from_str(source.excerpts()).map_err(|_| BAD)?;
            parts
                .as_array()
                .ok_or(BAD)?
                .iter()
                .filter_map(|m| m["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let text = utf16_prefix(&text, 3200).to_owned();
        let seal = revision(&json!([
            row,
            public,
            source.signature(),
            source.excerpts(),
            text,
            indexed,
            state["mission_pack_id"]
        ]));
        Ok(Source {
            row,
            public: public.to_owned(),
            text,
            indexed,
            seal,
        })
    }

    pub(crate) fn craft_source(&self, public: &str, count: usize) -> Result<Source> {
        use crate::store::host_search::without_document_tags;
        const LONG: &str = "选取的对话太长，请缩小范围后再提取技能。";
        if !matches!(count, 0 | 5 | 10) {
            return Err(CHANGED.into());
        }
        let row = self.host_id(public, false)?;
        let state = self.host_row(row)?;
        if !include(&state)
            || self.ticket_for(row).is_some()
            || state["loop_state"]["status"] == "active"
            || state["config_override"] != json!({})
        {
            return Err(CHANGED.into());
        }
        let start = if count == 0 {
            0
        } else {
            self.db.query_row("SELECT id FROM lines WHERE thread=? AND user=1 AND state='' ORDER BY id DESC LIMIT 1 OFFSET ?",params![row,count-1],|r|r.get::<_,i64>(0)).optional().map_err(db_error)?.unwrap_or(0)
        };
        let mut stmt=self.db.prepare("SELECT id,user,body FROM lines WHERE thread=? AND id>=? AND state='' ORDER BY id LIMIT 81").map_err(db_error)?;
        let mut rows = stmt.query(params![row, start]).map_err(db_error)?;
        let mut parts = Vec::new();
        let mut versions = Vec::new();
        let mut bytes = 0;
        while let Some(r) = rows.next().map_err(db_error)? {
            let body: String = r.get(2).map_err(db_error)?;
            bytes += body.len();
            if versions.len() >= 80 || bytes > 1024 * 1024 {
                return Err(LONG.into());
            }
            let user: bool = r.get(1).map_err(db_error)?;
            let safe = redact(&without_document_tags(&body)).0;
            let excerpt = utf16_prefix(safe.trim(), 400);
            versions.push((
                r.get::<_, i64>(0).map_err(db_error)?,
                user,
                revision(&json!(body)),
            ));
            if !excerpt.is_empty() {
                parts.push(json!({"role":if user{"user"}else{"assistant"},"text":excerpt}));
            }
        }
        if parts.is_empty() {
            return Err("没有可用的对话内容。".into());
        }
        let text = Value::Array(parts).to_string();
        if text.len() > 48 * 1024 {
            return Err(LONG.into());
        }
        let seal = revision(&json!([
            row,
            public,
            count,
            versions,
            state["mission_pack_id"]
        ]));
        Ok(Source {
            row,
            public: public.to_owned(),
            text,
            indexed: false,
            seal,
        })
    }

    pub(crate) fn candidates(&self, exclude: &Value) -> Result<(Vec<Source>, bool)> {
        if !exclude.is_null()
            && exclude.as_object().is_none_or(|o| {
                o.keys()
                    .any(|k| !matches!(k.as_str(), "since" | "exclude_keyword" | "topic_folders"))
            })
        {
            return Err(BAD.into());
        }
        let since = exclude
            .get("since")
            .map(|s| {
                DateTime::parse_from_rfc3339(s.as_str().ok_or(BAD)?)
                    .map(|v| v.timestamp_millis())
                    .map_err(|_| BAD)
            })
            .transpose()?
            .unwrap_or(0);
        let keyword = editor::text(&exclude["exclude_keyword"], 80, false)?.to_lowercase();
        let folders = exclude
            .get("topic_folders")
            .map(|v| {
                v.as_array()
                    .filter(|a| a.len() <= 50 && a.iter().all(Value::is_string))
                    .ok_or(BAD)
            })
            .transpose()?;
        let mut stmt=self.db.prepare("SELECT h.public_id,t.title,json_extract(h.metadata,'$.topic_folder') FROM host_threads h
            JOIN threads t ON t.id=h.thread WHERE t.archived=0 AND h.trashed IS NULL AND t.updated>=?1
            AND NOT EXISTS(SELECT 1 FROM native_workers WHERE child=h.thread OR parent=h.thread)
            AND EXISTS(SELECT 1 FROM lines WHERE thread=h.thread AND state='')
            ORDER BY t.updated DESC,t.id DESC").map_err(db_error)?;
        let ids = stmt
            .query_map([since], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(db_error)?;
        let mut list = vec![];
        for entry in ids {
            let (id, alias, folder) = entry.map_err(db_error)?;
            if folders.is_some_and(|fs| fs.iter().any(|f| f.as_str() == folder.as_deref())) {
                continue;
            }
            if !keyword.is_empty()
                && (alias.to_lowercase().contains(&keyword)
                    || self.contains_keyword(&id, &keyword)?)
            {
                continue;
            }
            let source = match self.draft_source(&id) {
                Ok(s) => s,
                Err(e) if e.starts_with("无法读写") => return Err(e),
                Err(_) => continue,
            };
            if list.len() == 200 {
                return Ok((list, true));
            }
            list.push(source);
        }
        Ok((list, false))
    }

    fn contains_keyword(&self, public: &str, keyword: &str) -> Result<bool> {
        let mut stmt = self
            .db
            .prepare("SELECT body FROM lines WHERE thread=?")
            .map_err(db_error)?;
        let mut rows = stmt
            .query([self.host_id(public, false)?])
            .map_err(db_error)?;
        while let Some(r) = rows.next().map_err(db_error)? {
            if r.get::<_, String>(0)
                .map_err(db_error)?
                .to_lowercase()
                .contains(keyword)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn draft_queue(&self) -> Result<Value> {
        let mut stmt=self.db.prepare("SELECT h.public_id,q.created FROM draft_queue q JOIN host_threads h ON h.thread=q.thread
            JOIN threads t ON t.id=h.thread WHERE h.trashed IS NULL AND t.archived=0 ORDER BY q.seq").map_err(db_error)?;
        let queue = stmt
            .query_map([], |r| {
                Ok(json!({"thread_id":r.get::<_,String>(0)?,"at":r.get::<_,String>(1)?}))
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        Ok(
            json!({"type":"pack.distill_status","armed":!queue.is_empty(),"queue_len":queue.len(),
            "queue":queue,"pending":[],"restart_note":RESTART}),
        )
    }
    pub(crate) fn queue_source(&self, id: &str) -> Result<()> {
        let src = self.draft_source(id)?;
        let changed=self.db.execute("INSERT INTO draft_queue(thread,created,seal) SELECT ?1,?2,?3
            WHERE (SELECT COUNT(*) FROM draft_queue)<200 OR EXISTS(SELECT 1 FROM draft_queue WHERE thread=?1)
            ON CONFLICT(thread) DO UPDATE SET created=excluded.created,seal=excluded.seal",
            params![src.row,Utc::now().to_rfc3339(),src.seal]).map_err(db_error)?;
        if changed != 1 {
            return Err("队列已满，请先整理已有任务。".into());
        }
        Ok(())
    }
    pub(crate) fn clear_queue(&self) -> Result<()> {
        self.db
            .execute("DELETE FROM draft_queue", [])
            .map_err(db_error)?;
        Ok(())
    }
    pub(crate) fn queued_source(&self) -> Result<Source> {
        let (public,seal):(String,String)=self.db.query_row("SELECT h.public_id,q.seal FROM draft_queue q JOIN host_threads h ON q.thread=h.thread
            JOIN threads t ON t.id=q.thread WHERE h.trashed IS NULL AND t.archived=0 ORDER BY q.seq LIMIT 1",[],
            |r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(db_error)?.ok_or("队列已空。")?;
        let src = self.draft_source(&public)?;
        if src.seal != seal {
            return Err(CHANGED.into());
        }
        Ok(src)
    }
    pub(crate) fn finish_queued(&self, src: &Source) -> Result<usize> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        if self.queued_source()? != *src {
            return Err(CHANGED.into());
        }
        if tx
            .execute(
                "DELETE FROM draft_queue WHERE thread=? AND seal=?",
                params![src.row, src.seal],
            )
            .map_err(db_error)?
            != 1
        {
            return Err(CHANGED.into());
        }
        let left = self.draft_queue()?["queue_len"].as_u64().ok_or(BAD)? as usize;
        tx.commit().map_err(db_error)?;
        Ok(left)
    }
}
