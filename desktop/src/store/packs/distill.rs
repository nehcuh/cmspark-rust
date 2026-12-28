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
    pub row: i64,
    pub seal: String,
    updated: i64,
}
pub(crate) fn fingerprint(input: &Value) -> String {
    revision(input)
}
pub(super) mod scan;
pub(crate) use scan::{Epoch, Scan};
fn include(row: &Value) -> bool {
    row["trashed_at"].is_null()
        && row["agent_role"].is_null()
        && row["mission_pack_id"] != "meeting-minutes"
        && row["meeting_id"].is_null()
}

// Preserve the newest messages first. Only clip after complete redaction,
// never leaving a fragment of the redaction marker as apparent evidence.
fn recent_text(lines: &[String], limit: usize) -> String {
    const MARK: &str = "【已截断】";
    let mut remaining = limit;
    for (i, line) in lines.iter().enumerate().rev() {
        let separator = usize::from(i + 1 < lines.len());
        let units = line.encode_utf16().count() + separator;
        if units > remaining {
            let newer = lines[i + 1..].join("\n");
            let marker = MARK.encode_utf16().count() + 1;
            if remaining < marker + separator {
                // Make room for the notice even for a near-limit newest message.
                return format!(
                    "{MARK}\n{}",
                    safe_prefix(&newer, limit.saturating_sub(marker))
                );
            }
            let prefix = safe_prefix(line, remaining - marker - separator);
            let mut text = format!("{prefix}\n{MARK}");
            if !newer.is_empty() {
                text.push('\n');
                text.push_str(&newer);
            }
            return text;
        }
        remaining -= units;
    }
    lines.join("\n")
}

fn safe_prefix(text: &str, units: usize) -> &str {
    let prefix = utf16_prefix(text, units);
    if let Some(at) = prefix.rfind('[')
        && text[at..].starts_with("[REDACTED]")
        && prefix.len() - at < "[REDACTED]".len()
    {
        return &prefix[..at];
    }
    prefix
}

impl Store {
    pub(crate) fn draft_source(&self, public: &str) -> Result<Source> {
        self.source_for_draft(public, None, false)
    }

    /// A rolling delivery must include the newest available message excerpts,
    /// even when a historical digest is available.
    pub(in crate::store) fn source_for_draft(
        &self,
        public: &str,
        recent: Option<usize>,
        legacy: bool,
    ) -> Result<Source> {
        let row = self.host_id(public, false)?;
        let state = self.host_row(row)?;
        if !include(&state) {
            return Err("不能使用会议或协作会话归纳专家。".into());
        }
        let mut preview = Vec::new();
        let source = self.digest_source_with_preview(
            public,
            (recent.is_some() && !legacy).then_some(&mut preview),
        )?;
        let digest = &state["digest"];
        let indexed = recent.is_none()
            && source.indexed()
            && digest["tldr"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty());
        let text = if let Some(limit) = recent.filter(|_| !legacy) {
            recent_text(&preview, limit)
        } else if indexed {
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
            let lines = parts
                .as_array()
                .ok_or(BAD)?
                .iter()
                .filter_map(|m| m["text"].as_str())
                .collect::<Vec<_>>();
            let mut start = 0;
            if let Some(limit) = recent {
                let mut remaining = limit;
                for (i, line) in lines.iter().enumerate().rev() {
                    let len = line.encode_utf16().count() + usize::from(i + 1 < lines.len());
                    if len > remaining {
                        start = i + 1;
                        break;
                    }
                    remaining -= len;
                }
            }
            lines[start..].join("\n")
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
            updated: 0,
            public: public.to_owned(),
            text,
            indexed,
            seal,
        })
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
#[cfg(test)]
mod tests;
