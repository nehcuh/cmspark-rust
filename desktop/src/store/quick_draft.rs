//! One active Mini editor and parked drafts keyed by stable conversation ID.
//! Only an explicit quit decision can save file names. Never store paths or content.
use super::{Connection, OptionalExtension, Result, Store, db_error, params, taints::TaintSet};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS mini_draft (
           slot INTEGER PRIMARY KEY CHECK(slot=1), body TEXT NOT NULL, mask INTEGER NOT NULL,
           thread TEXT NOT NULL, last_reply TEXT, reselect INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS mini_shelf (
           thread TEXT PRIMARY KEY, body TEXT NOT NULL, mask INTEGER NOT NULL,
           last_reply TEXT, reselect INTEGER NOT NULL, names TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS editor_reminders (
           row_id INTEGER PRIMARY KEY, names TEXT NOT NULL
         );
         CREATE TRIGGER IF NOT EXISTS forget_deleted_editors AFTER DELETE ON host_threads BEGIN
            DELETE FROM mini_shelf WHERE thread=OLD.public_id;
            DELETE FROM editor_reminders WHERE row_id=OLD.thread OR
              (row_id=-1 AND EXISTS(SELECT 1 FROM mini_draft WHERE thread=OLD.public_id));
            DELETE FROM mini_draft WHERE thread=OLD.public_id;
         END;",
    )
    .map_err(db_error)
}

// Send and handoff consume the single Mini editor in their own transaction.
// A crash must not resurrect a submitted message as a second, unsent draft.
pub(super) fn clear(db: &Connection) -> Result<()> {
    db.execute("DELETE FROM editor_reminders WHERE row_id=-1", [])
        .map_err(db_error)?;
    db.execute("DELETE FROM mini_draft WHERE slot=1", [])
        .map_err(db_error)?;
    Ok(())
}

#[derive(Clone, Default)]
pub(crate) struct Draft {
    pub names: Vec<String>,
    pub body: String,
    pub taints: TaintSet,
    pub thread: String,
    pub last_reply: Option<String>,
    pub reselect: u8,
}

impl Store {
    pub(crate) fn quick_draft(&self) -> Result<Option<Draft>> {
        self.db
            .query_row(
                "SELECT body,mask,thread,last_reply,reselect FROM mini_draft WHERE slot=1",
                [],
                |r| {
                    Ok(Draft {
                        names: Vec::new(),
                        body: r.get(0)?,
                        taints: TaintSet::from_db(r.get(1)?),
                        thread: r.get(2)?,
                        last_reply: r.get(3)?,
                        reselect: r.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(db_error)
    }

    #[cfg(test)]
    pub(crate) fn save_quick_draft(
        &self,
        body: &str,
        taints: &TaintSet,
        thread: &str,
        last_reply: Option<&str>,
        reselect: u8,
    ) -> Result<()> {
        self.write_mini(&Draft {
            body: body.to_owned(),
            taints: taints.clone(),
            thread: thread.to_owned(),
            last_reply: last_reply.map(str::to_owned),
            reselect,
            names: vec![],
        })
    }

    pub(crate) fn write_mini(&self, d: &Draft) -> Result<()> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        write_active(&tx, d)?;
        tx.commit().map_err(db_error)
    }

    pub(crate) fn mini_shelf(&self) -> Result<Vec<Draft>> {
        let mut stmt = self
            .db
            .prepare("SELECT thread,body,mask,last_reply,reselect,names FROM mini_shelf")
            .map_err(db_error)?;
        let mut rows = stmt.query([]).map_err(db_error)?;
        let mut out = vec![];
        while let Some(row) = rows.next().map_err(db_error)? {
            out.push(Draft {
                thread: row.get(0).map_err(db_error)?,
                body: row.get(1).map_err(db_error)?,
                taints: TaintSet::from_db(row.get(2).map_err(db_error)?),
                last_reply: row.get(3).map_err(db_error)?,
                reselect: row.get(4).map_err(db_error)?,
                names: decode_names(row.get(5).map_err(db_error)?)?,
            });
        }
        Ok(out)
    }

    pub(crate) fn editor_reminders(&self) -> Result<std::collections::HashMap<i64, Vec<String>>> {
        let mut stmt = self
            .db
            .prepare("SELECT row_id,names FROM editor_reminders")
            .map_err(db_error)?;
        let mut rows = stmt.query([]).map_err(db_error)?;
        let mut out = std::collections::HashMap::new();
        while let Some(row) = rows.next().map_err(db_error)? {
            out.insert(
                row.get(0).map_err(db_error)?,
                decode_names(row.get(1).map_err(db_error)?)?,
            );
        }
        Ok(out)
    }
    pub(crate) fn dismiss_files(&self, row: i64) -> Result<()> {
        self.db
            .execute("DELETE FROM editor_reminders WHERE row_id=?", [row])
            .map_err(db_error)?;
        Ok(())
    }

    pub(crate) fn switch_mini(
        &self,
        previous: &Draft,
        shelf_key: &str,
        next: &Draft,
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        if previous.pending() {
            park(&tx, previous)?;
        }
        tx.execute("DELETE FROM mini_shelf WHERE thread=?", [shelf_key])
            .map_err(db_error)?;
        write_active(&tx, next)?;
        tx.commit().map_err(db_error)
    }

    pub(crate) fn finish_editors(
        &self,
        active: &Draft,
        parked: &[Draft],
        files: &[(i64, Vec<String>)],
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        tx.execute("DELETE FROM mini_shelf", []).map_err(db_error)?;
        tx.execute("DELETE FROM editor_reminders", [])
            .map_err(db_error)?;
        write_active(&tx, active)?;
        for item in parked {
            park(&tx, item)?;
        }
        for (row, names) in files {
            write_names(&tx, *row, names)?;
        }
        tx.commit().map_err(db_error)
    }
}

impl Draft {
    pub(crate) fn pending(&self) -> bool {
        !self.body.is_empty() || self.reselect != 0
    }
}

fn decode_names(raw: String) -> Result<Vec<String>> {
    serde_json::from_str(&raw).map_err(|_| "无法读取草稿附件提示。".into())
}

fn write_names(db: &Connection, row: i64, names: &[String]) -> Result<()> {
    if !names.is_empty() {
        db.execute(
            "INSERT OR REPLACE INTO editor_reminders(row_id,names) VALUES(?,?)",
            params![row, serde_json::json!(names).to_string()],
        )
        .map_err(db_error)?;
    }
    Ok(())
}

fn write_active(db: &Connection, d: &Draft) -> Result<()> {
    clear(db)?;
    if d.pending() {
        db.execute(
            "INSERT INTO mini_draft(slot,body,mask,thread,last_reply,reselect) VALUES(1,?,?,?,?,?)",
            params![
                d.body,
                d.taints.to_mask(),
                d.thread,
                d.last_reply,
                d.reselect
            ],
        )
        .map_err(db_error)?;
        write_names(db, -1, &d.names)?;
    }
    Ok(())
}

fn park(db: &Connection, d: &Draft) -> Result<()> {
    db.execute(
        "INSERT INTO mini_shelf(thread,body,mask,last_reply,reselect,names) VALUES(?,?,?,?,?,?)",
        params![
            d.thread,
            d.body,
            d.taints.to_mask(),
            d.last_reply,
            d.reselect,
            serde_json::json!(d.names).to_string()
        ],
    )
    .map_err(db_error)?;
    Ok(())
}
