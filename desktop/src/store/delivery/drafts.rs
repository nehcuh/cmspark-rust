//! Local assistant editor checkpoints, separate from the method used by the
//! scheduler. Negative slots form the draft stack, positive ones belong to
//! a saved assistant and are accessible only by explicitly opening a copy.
use super::*;

pub(crate) struct Record {
    pub body: String,
    pub sources: Vec<Origin>,
    pub comparison: bool,
}

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS delivery_editors(
            slot INTEGER PRIMARY KEY, plan INTEGER REFERENCES delivery_methods(plan) ON DELETE CASCADE,
            body TEXT NOT NULL, sources TEXT NOT NULL,
            CHECK ((slot<0 AND plan IS NULL) OR (slot>0 AND plan=slot))
        );
        CREATE TRIGGER IF NOT EXISTS forget_editor_thread AFTER DELETE ON host_threads BEGIN
            DELETE FROM delivery_editors WHERE EXISTS (
                SELECT 1 FROM json_each(sources) WHERE json_extract(value,'$.Conversation')=old.public_id);
        END;
        CREATE TRIGGER IF NOT EXISTS forget_editor_meeting AFTER DELETE ON native_jobs BEGIN
            DELETE FROM delivery_editors WHERE EXISTS (
                SELECT 1 FROM json_each(sources) WHERE json_extract(value,'$.Meeting')=old.id);
        END;",
    ).map_err(db_error)
}

pub(super) fn sources_present(db: &Connection, record: &Record) -> Result<bool> {
    // An editor may still be in memory after the underlying thread or meeting
    // was deleted. Never resurrect a removed source's quotes on shutdown.
    for source in &record.sources {
        let present: bool = match source {
            Origin::Conversation(id) => db.query_row(
                "SELECT EXISTS(SELECT 1 FROM host_threads WHERE public_id=?)",
                [id],
                |r| r.get(0),
            ),
            Origin::Meeting(id) => db.query_row(
                "SELECT EXISTS(SELECT 1 FROM native_jobs WHERE id=?)",
                [id],
                |r| r.get(0),
            ),
        }
        .map_err(db_error)?;
        if !present {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn write(db: &Connection, slot: i64, record: &Record) -> Result<()> {
    if record.body.len() > 1024 * 1024 {
        return Err("助手草稿过长，未保存。请缩短内容。".into());
    }
    let sources = serde_json::to_string(&record.sources).map_err(|_| INVALID)?;
    db.execute(
        "INSERT INTO delivery_editors(slot,plan,body,sources) VALUES(?,?,?,?)",
        params![slot, (slot > 0).then_some(slot), record.body, sources],
    )
    .map_err(db_error)?;
    Ok(())
}

pub(super) fn write_stack(db: &Connection, stack: &[Record]) -> Result<usize> {
    db.execute("DELETE FROM delivery_editors WHERE slot<0", [])
        .map_err(db_error)?;
    let mut skipped = 0;
    for (index, draft) in stack.iter().enumerate() {
        if !sources_present(db, draft)? {
            skipped += 1;
            continue;
        }
        write(db, -(index as i64) - 1, draft)?;
    }
    Ok(skipped)
}

impl Store {
    pub(crate) fn save_delivery_stack(&self, stack: &[Record]) -> Result<usize> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let skipped = write_stack(&tx, stack)?;
        tx.commit().map_err(db_error)?;
        Ok(skipped)
    }
    pub(crate) fn delivery_stack(&self) -> Result<Vec<String>> {
        self.db
            .prepare("SELECT body FROM delivery_editors WHERE slot<0 ORDER BY slot DESC")
            .map_err(db_error)?
            .query_map([], |row| row.get(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)
    }
    pub(crate) fn has_comparison(&self, id: u64) -> Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM delivery_editors WHERE slot=? AND plan IS NOT NULL)",
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)
    }
    pub(crate) fn saved_comparison(&self, id: u64) -> Result<String> {
        self.db
            .query_row(
                "SELECT body FROM delivery_editors WHERE slot=? AND plan IS NOT NULL",
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)
    }
}
