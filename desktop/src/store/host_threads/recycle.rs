//! Desktop and Chrome share host_threads.trashed, including archived originals.
//! The desktop retains only a small snapshot for its confirmation and undo UI.
use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Recycled {
    pub id: i64,
    pub public: String,
    pub title: String,
    pub stamp: i64,
    pub messages: usize,
    pub acp_turns: usize,
    pub workers: usize,
    pub draft: bool,
}

impl Store {
    pub(crate) fn recycled(&self, id: Option<i64>) -> Result<Vec<Recycled>> {
        let mut q = self
            .db
            .prepare(
                "SELECT t.id,h.public_id,COALESCE(NULLIF(t.title,''),'新对话'),h.trashed,
                (SELECT COUNT(*) FROM lines WHERE thread=t.id),
                (SELECT COUNT(*) FROM native_workers WHERE parent=t.id),
                EXISTS(SELECT 1 FROM drafts WHERE thread=t.id AND body<>''
                    UNION ALL SELECT 1 FROM mini_draft WHERE thread=h.public_id
                    UNION ALL SELECT 1 FROM mini_shelf WHERE thread=h.public_id
                    UNION ALL SELECT 1 FROM editor_reminders WHERE row_id=t.id),
                (SELECT COUNT(*) FROM acp_history WHERE thread=t.id)
             FROM host_threads h JOIN threads t ON t.id=h.thread
             WHERE h.trashed IS NOT NULL AND t.archived=0 AND (?1 IS NULL OR t.id=?1)
                AND NOT EXISTS(SELECT 1 FROM native_workers WHERE child=t.id)
             ORDER BY h.trashed DESC,t.id DESC",
            )
            .map_err(db_error)?;
        q.query_map([id], |r| {
            Ok(Recycled {
                id: r.get(0)?,
                public: r.get(1)?,
                title: r.get(2)?,
                stamp: r.get(3)?,
                messages: r.get(4)?,
                workers: r.get(5)?,
                draft: r.get(6)?,
                acp_turns: r.get(7)?,
            })
        })
        .map_err(db_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_error)
    }

    pub(crate) fn trash_selected(&mut self) -> Result<Recycled> {
        if self.sending() || self.selected == 0 {
            return Err("当前对话不能移入回收站。".into());
        }
        self.ensure_pending_unresolved_clears_flushed()?;
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let id = self.selected;
        // Archived rows aren't visible to the extension. Move into the shared
        // bin atomically so the conversation can be restored from either end.
        changed_thread(tx.execute(
            "UPDATE threads SET archived=0 WHERE id=?1 AND EXISTS(
                SELECT 1 FROM host_threads WHERE thread=?1 AND trashed IS NULL)",
            [id],
        ))?;
        self.write_remove(&self.public_id(id)?, "trash", false)?;
        let entry = self.recycled(Some(id))?.pop().ok_or("对话未移入回收站。")?;
        tx.commit().map_err(db_error)?;
        self.lines.clear();
        self.selected_public_id = None;
        self.selected = 0;
        Ok(entry)
    }

    pub(crate) fn change_recycled(&self, entry: &Recycled, hard: bool) -> Result<Value> {
        let mode = if hard { "hard" } else { "restore" };
        self.remove_checked(&entry.public, mode, false, Some(entry))
    }

    pub(crate) fn purge_recycled(&self, public: &str) -> Result<Value> {
        let id = self.host_id(public, true)?;
        let entry = self.recycled(Some(id))?.pop().ok_or("not_trashed")?;
        self.change_recycled(&entry, true)
    }
}
