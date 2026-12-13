//! A private Mini request can visit passive knowledge and committed messages.
//! Keep SQLite on its owner. Return one bounded batch, never a live statement.
use super::{LIMIT, Result, Store, Value, db_error, params};
use crate::store::host_search::{Field, normalize_query, score};
use rusqlite::OptionalExtension;
use std::cmp::Reverse;

pub(crate) const CHANGED: &str = "原文或对话已变化，请重新搜索。";
pub(crate) const LIMIT_REACHED: &str = "本次检索范围过大，未返回不完整结果。";
const BATCH_BYTES: usize = 256 * 1024;
const MAX_ITEM: usize = 2 * 1024 * 1024;

pub(crate) fn query(raw: &str) -> Result<String> {
    let text = normalize_query(raw);
    if text.is_empty() || text.contains(char::is_control) {
        return Err("请输入搜索关键词。".into());
    }
    Ok(text)
}
pub(crate) fn relevance(fields: &[String; 3], query: &str) -> f64 {
    score(
        &[
            Field::new(&fields[0], 1., true),
            Field::new(&fields[1], 0.8, false),
            Field::new(&fields[2], 0.8, false),
        ],
        query,
    )
}
pub(crate) fn matches_field(s: &str, query: &str, title: bool) -> bool {
    score(&[Field::new(s, 1., title)], query) > 0.
}

pub(crate) enum Passage {
    Document {
        id: String,
        meta: Value,
        body: String,
    },
    Message {
        thread: String,
        id: String,
        title: String,
        user: bool,
        created: i64,
        body: String,
    },
}
impl Passage {
    fn bytes(&self) -> usize {
        match self {
            Self::Document { body, .. } | Self::Message { body, .. } => body.len(),
        }
    }
}

const VISIBLE: &str = " FROM host_threads h JOIN threads t ON t.id=h.thread
    WHERE t.archived=0 AND h.trashed IS NULL
      AND COALESCE(json_extract(h.metadata,'$.agent_role'),'')<>'worker'
      AND NOT EXISTS(SELECT 1 FROM native_workers w WHERE w.child=t.id)";

fn document(db: &Store, id: &str) -> Result<Passage> {
    // Use the same validation and passive-only bucket as knowledge.get.
    let d = db.document(false, id)?;
    Ok(Passage::Document {
        id: id.to_owned(),
        meta: d.meta,
        body: d.body,
    })
}

fn message(r: &rusqlite::Row<'_>, thread: &str) -> rusqlite::Result<Passage> {
    if r.get::<_, usize>(4)? > MAX_ITEM {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(Passage::Message {
        thread: thread.to_owned(),
        id: r.get(1)?,
        created: r.get(2)?,
        user: r.get(3)?,
        body: r.get(5)?,
        title: r.get(6)?,
    })
}
const MESSAGES: &str =
    "SELECT l.id,m.public_id,m.created,l.user,length(CAST(l.body AS BLOB)),l.body,t.title
    FROM lines l JOIN host_messages m ON m.line=l.id AND m.thread=l.thread
    JOIN threads t ON t.id=l.thread WHERE l.thread=?1 AND l.state=''";

pub(crate) fn read(db: &Store, thread: Option<&str>, id: &str) -> Result<Passage> {
    let Some(thread) = thread else {
        return document(db, id);
    };
    let row: i64 = db
        .db
        .query_row(
            &format!("SELECT h.thread {VISIBLE} AND h.public_id=?"),
            [thread],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_error)?
        .ok_or(CHANGED)?;
    db.db
        .query_row(
            &format!("{MESSAGES} AND m.public_id=?2"),
            params![row, id],
            |r| message(r, thread),
        )
        .optional()
        .map_err(db_error)?
        .ok_or_else(|| CHANGED.into())
}

#[derive(PartialEq, Eq, Copy, Clone)]
pub(crate) struct Version(u64, i64);
impl Version {
    pub(crate) fn at(db: &Store) -> Result<Self> {
        Ok(Self(
            db.db.total_changes(),
            db.db
                .query_row("PRAGMA data_version", [], |r| r.get(0))
                .map_err(db_error)?,
        ))
    }
    pub(crate) fn check(&self, db: &Store) -> Result<()> {
        if Self::at(db)? != *self {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

pub(crate) struct Cursor {
    docs: Vec<String>,
    threads: Vec<(Reverse<i64>, String, i64)>,
    key: Option<i64>,
    line: i64,
    remaining: usize,
    bytes: usize,
}
impl Cursor {
    pub(crate) fn new(db: &Store, with_history: bool) -> Result<Self> {
        let mut stmt = db
            .db
            .prepare("SELECT id FROM panel_documents WHERE skill=0 ORDER BY id DESC LIMIT ?")
            .map_err(db_error)?;
        let docs = stmt
            .query_map([LIMIT + 1], |r| r.get(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        if docs.len() > LIMIT {
            return Err(LIMIT_REACHED.into());
        }
        Ok(Self {
            docs,
            threads: vec![],
            key: with_history.then_some(0),
            line: i64::MAX,
            remaining: 100_000,
            bytes: 0,
        })
    }
    fn index(&mut self, db: &Store, key: i64) -> Result<()> {
        // Page metadata by primary key once. Repeating a growing SQL OFFSET
        // would re-read all older transcripts for every subsequent batch.
        let mut stmt=db.db.prepare(&format!("SELECT t.updated,h.public_id,h.thread {VISIBLE} AND h.thread>? ORDER BY h.thread LIMIT 256")).map_err(db_error)?;
        let mut rows = stmt.query([key]).map_err(db_error)?;
        let mut n = 0;
        while let Some(r) = rows.next().map_err(db_error)? {
            let row: i64 = r.get(2).map_err(db_error)?;
            self.threads.push((
                Reverse(r.get(0).map_err(db_error)?),
                r.get(1).map_err(db_error)?,
                row,
            ));
            if self.threads.len() > 32768 {
                return Err(LIMIT_REACHED.into());
            }
            self.key = Some(row);
            n += 1;
        }
        if n < 256 {
            self.key = None;
            self.threads.sort_unstable_by(|a, b| b.cmp(a));
        }
        Ok(())
    }
    pub(crate) fn next(&mut self, db: &Store) -> Result<Option<Vec<Passage>>> {
        let mut out = vec![];
        let mut bytes = 0;
        if !self.docs.is_empty() {
            while bytes < BATCH_BYTES && out.len() < 8 {
                let Some(id) = self.docs.pop() else {
                    break;
                };
                let item = if self.key.is_some() {
                    document(db, &id)?
                } else {
                    // Legacy title-only search must never open a document body.
                    let raw: String = db
                        .db
                        .query_row(
                            "SELECT metadata FROM panel_documents WHERE skill=0 AND id=?",
                            [&id],
                            |r| r.get(0),
                        )
                        .map_err(db_error)?;
                    let meta = serde_json::from_str(&raw).map_err(|_| CHANGED)?;
                    Passage::Document {
                        id,
                        meta,
                        body: String::new(),
                    }
                };
                bytes += item.bytes();
                out.push(item);
            }
        } else if let Some(key) = self.key {
            self.index(db, key)?;
        } else if self.threads.is_empty() {
            return Ok(None);
        } else {
            let mut stmt = db
                .db
                .prepare(&format!(
                    "{MESSAGES} AND l.id<?2 ORDER BY l.id DESC LIMIT 64"
                ))
                .map_err(db_error)?;
            'batch: for _ in 0..24 {
                let Some((_, id, row)) = self.threads.last() else {
                    break;
                };
                let mut rows = stmt.query(params![row, self.line]).map_err(db_error)?;
                while let Some(r) = rows.next().map_err(db_error)? {
                    let item = message(r, id).map_err(db_error)?;
                    self.line = r.get(0).map_err(db_error)?;
                    bytes += item.bytes();
                    out.push(item);
                    if out.len() >= 64 || bytes >= BATCH_BYTES {
                        break 'batch;
                    }
                }
                self.threads.pop();
                self.line = i64::MAX;
            }
        }
        self.bytes += bytes;
        self.remaining = self.remaining.checked_sub(out.len()).ok_or(LIMIT_REACHED)?;
        if self.bytes > 128 * 1024 * 1024 {
            return Err(LIMIT_REACHED.into());
        }
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::{Cursor, Passage, Store, params, read};
    use serde_json::json;

    #[test]
    fn worker_messages_and_interrupted_output_never_enter_mini_or_open_by_id() {
        let mut db = Store::memory();
        for key in ["owner", "worker"] {
            db.host_create(&json!({"id":key})).unwrap();
        }
        let owner = db.host_id("owner", false).unwrap();
        let worker = db.host_id("worker", false).unwrap();
        for row in [owner, worker] {
            let run = db.host_begin(row, "visible user", None, None).unwrap();
            db.delta(run.ticket, "interrupted");
            assert!(db.finish(run.ticket, Err("stopped".into())).unwrap());
        }
        let hidden = db.host_history(worker).unwrap()["messages"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let failed = db.host_history(owner).unwrap()["messages"][1]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        db.db.execute("INSERT INTO native_workers(child,parent,run,label) VALUES(?,?,'fixture','fixture')",params![worker,owner]).unwrap();
        assert!(read(&db, Some("worker"), &hidden).is_err());
        assert!(read(&db, Some("owner"), &failed).is_err());
        let mut list = Cursor::new(&db, true).unwrap();
        let mut items = vec![];
        while let Some(batch) = list.next(&db).unwrap() {
            items.extend(batch);
        }
        assert_eq!(items.len(), 1);
        assert!(
            matches!(&items[0],Passage::Message{thread,body,..} if thread=="owner" && body=="visible user")
        );
    }
}
