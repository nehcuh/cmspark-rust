//! Keyset scans on the owning SQLite connection. The GPUI caller yields between
//! pages. SQLite cursors and transcript locks never span an await or model call.
use super::*;
use std::collections::HashSet;

const TOO_LARGE: &str = "本次范围过大，未送入模型。请缩小时间范围或选择最近几轮。";
const NO_TEXT: &str = "没有可用的对话内容。";
const MAX_ROW: usize = 1024 * 1024;
const MAX_TEXT: usize = 12 * 1024 * 1024;
const MAX_THREADS: usize = 4096;
const MAX_LINES: usize = 4000;
const LINES_PER_PAGE: usize = 20;

#[derive(Copy, Clone, PartialEq)]
pub(crate) struct Epoch(i64, i64);

pub(in crate::store::packs) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS draft_receipts(
            seq INTEGER PRIMARY KEY AUTOINCREMENT, fingerprint TEXT UNIQUE NOT NULL);
         CREATE TEMP TABLE draft_epoch(epoch INTEGER NOT NULL);
         INSERT INTO draft_epoch VALUES(0);",
    )
    .map_err(db_error)?;
    // Unrelated timers, preferences and telemetry must not abort a long scan.
    // Catch even a transcript change reverted between two GPUI callbacks.
    for table in [
        "threads",
        "host_threads",
        "lines",
        "native_workers",
        "active_packs",
    ] {
        for action in ["INSERT", "UPDATE", "DELETE"] {
            db.execute_batch(&format!(
                "CREATE TEMP TRIGGER draft_{table}_{action} AFTER {action} ON main.{table}
                 BEGIN UPDATE draft_epoch SET epoch=epoch+1; END;"
            ))
            .map_err(db_error)?;
        }
    }
    Ok(())
}

impl Store {
    pub(crate) fn draft_epoch(&self) -> Result<Epoch> {
        self.db
            .query_row(
                "SELECT epoch,(SELECT data_version FROM pragma_data_version) FROM temp.draft_epoch",
                [],
                |r| Ok(Epoch(r.get(0)?, r.get(1)?)),
            )
            .map_err(db_error)
    }
    pub(crate) fn draft_title(&self, row: i64) -> Result<String> {
        let title: String = self
            .db
            .query_row(
                "SELECT title FROM threads WHERE id=? AND archived=0",
                [row],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        Ok(utf16_prefix(&redact(&title).0, 60).to_owned())
    }
    pub(crate) fn draft_seen(&self, key: &str) -> Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM draft_receipts WHERE fingerprint=?)",
                [key],
                |r| r.get(0),
            )
            .map_err(db_error)
    }
    pub(crate) fn remember_draft(&self, key: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        tx.execute(
            "INSERT OR REPLACE INTO draft_receipts(fingerprint) VALUES(?)",
            [key],
        )
        .map_err(db_error)?;
        tx.execute("DELETE FROM draft_receipts WHERE seq <= (SELECT seq FROM draft_receipts ORDER BY seq DESC LIMIT 1 OFFSET 512)",[]).map_err(db_error)?;
        tx.commit().map_err(db_error)
    }
}

struct Filters {
    since: i64,
    keyword: String,
    folders: HashSet<String>,
}
impl Filters {
    fn parse(exclude: &Value) -> Result<Self> {
        if !exclude.is_null()
            && exclude.as_object().is_none_or(|o| {
                o.keys()
                    .any(|k| !matches!(k.as_str(), "since" | "exclude_keyword" | "topic_folders"))
            })
        {
            return Err(CHANGED.into());
        }
        let since = exclude
            .get("since")
            .map(|s| {
                DateTime::parse_from_rfc3339(s.as_str().ok_or(CHANGED)?)
                    .map(|v| v.timestamp_millis())
                    .map_err(|_| CHANGED)
            })
            .transpose()?
            .unwrap_or(0);
        let keyword = editor::text(&exclude["exclude_keyword"], 80, false)?.to_lowercase();
        let mut folders = HashSet::new();
        if let Some(list) = exclude.get("topic_folders") {
            for item in list.as_array().filter(|a| a.len() <= 50).ok_or(CHANGED)? {
                folders.insert(editor::text(item, 256, true)?.to_owned());
            }
        }
        Ok(Self {
            since,
            keyword,
            folders,
        })
    }
}

struct Skill {
    count: usize,
    row: i64,
    id: String,
    cursor: i64,
    seen: usize,
}
struct History {
    filters: Filters,
    cursor: i64,
    checked: usize,
    keyword: Option<(i64, String, i64)>,
}
enum Scope {
    All(History),
    Skill(Skill),
}
#[derive(Default)]
struct Collected {
    text: usize,
    bytes: usize,
    parts: Vec<Source>,
}
impl Collected {
    fn add(&mut self, src: Source) -> Result<()> {
        self.text += src.text.len();
        if self.text > MAX_TEXT || self.parts.len() >= MAX_THREADS {
            return Err(TOO_LARGE.into());
        }
        self.parts.push(src);
        Ok(())
    }
    fn budget(&mut self, len: usize) -> Result<()> {
        self.bytes += len;
        if len > MAX_ROW || self.bytes > 128 * MAX_ROW {
            return Err(TOO_LARGE.into());
        }
        Ok(())
    }
}

pub(crate) struct Scan {
    scope: Scope,
    pub epoch: Epoch,
    collected: Collected,
}
impl Scan {
    pub fn history(db: &Store, exclude: &Value) -> Result<Self> {
        Ok(Self {
            scope: Scope::All(History {
                filters: Filters::parse(exclude)?,
                cursor: i64::MAX,
                checked: 0,
                keyword: None,
            }),
            epoch: db.draft_epoch()?,
            collected: Collected::default(),
        })
    }
    pub fn skill(db: &Store, id: &str, count: usize) -> Result<Self> {
        if !matches!(count, 0 | 5 | 10) {
            return Err(CHANGED.into());
        }
        let row = db.host_id(id, false)?;
        let state = db.host_row(row)?;
        if !include(&state)
            || db.ticket_for(row).is_some()
            || state["loop_state"]["status"] == "active"
            || state["config_override"] != json!({})
        {
            return Err(CHANGED.into());
        }
        let cursor = if count == 0 {
            0
        } else {
            db.db.query_row("SELECT id FROM lines WHERE thread=? AND user=1 AND state='' ORDER BY id DESC LIMIT 1 OFFSET ?",params![row,count-1],|r|r.get::<_,i64>(0)).optional().map_err(db_error)?.unwrap_or(0).saturating_sub(1)
        };
        Ok(Self {
            scope: Scope::Skill(Skill {
                count,
                row,
                id: id.to_owned(),
                cursor,
                seen: 0,
            }),
            epoch: db.draft_epoch()?,
            collected: Collected::default(),
        })
    }
    pub fn advance(&mut self, db: &Store) -> Result<bool> {
        if db.draft_epoch()? != self.epoch {
            return Err(CHANGED.into());
        }
        match &mut self.scope {
            Scope::All(s) => s.page(db, &mut self.collected),
            Scope::Skill(s) => s.page(db, &mut self.collected),
        }
    }
    pub fn finish(self) -> Vec<Source> {
        let mut parts = self.collected.parts;
        if matches!(self.scope, Scope::All(_)) {
            parts.sort_by_key(|p| std::cmp::Reverse((p.updated, p.row)));
        }
        parts
    }
}

impl Skill {
    fn page(&mut self, db: &Store, out: &mut Collected) -> Result<bool> {
        use crate::store::host_search::without_document_tags;
        let mut stmt=db.db.prepare("SELECT id,user,length(CAST(body AS BLOB)),body FROM lines WHERE thread=? AND id>? AND state='' ORDER BY id LIMIT ?").map_err(db_error)?;
        let mut rows = stmt
            .query(params![self.row, self.cursor, LINES_PER_PAGE])
            .map_err(db_error)?;
        let mut versions = vec![];
        let mut parts = vec![];
        let start = out.bytes;
        while let Some(r) = rows.next().map_err(db_error)? {
            out.budget(r.get(2).map_err(db_error)?)?;
            self.seen += 1;
            if self.seen > MAX_LINES || out.bytes > 32 * MAX_ROW {
                return Err(TOO_LARGE.into());
            }
            self.cursor = r.get(0).map_err(db_error)?;
            let user: bool = r.get(1).map_err(db_error)?;
            let body: String = r.get(3).map_err(db_error)?;
            let safe = redact(&without_document_tags(&body)).0;
            let excerpt = utf16_prefix(safe.trim(), 400);
            versions.push((self.cursor, user, revision(&json!(body))));
            if !excerpt.is_empty() {
                parts.push(json!({"role":if user{"user"}else{"assistant"},"text":excerpt}));
            }
            if out.bytes - start >= MAX_ROW / 2 {
                break;
            }
        }
        let finished = versions.is_empty();
        if !parts.is_empty() {
            let seal = revision(&json!([self.row, self.id, self.count, versions]));
            let text = Value::Array(parts).to_string();
            if text.len() > 48 * 1024 || out.parts.len() >= 256 {
                return Err(TOO_LARGE.into());
            }
            out.add(Source {
                row: self.row,
                public: self.id.clone(),
                text,
                indexed: false,
                seal,
                updated: 0,
            })?;
        }
        if finished && out.parts.is_empty() {
            return Err(NO_TEXT.into());
        }
        Ok(finished)
    }
}

impl History {
    fn page(&mut self, db: &Store, out: &mut Collected) -> Result<bool> {
        let mut stmt=db.db.prepare("SELECT h.thread,h.public_id,t.title,json_extract(h.metadata,'$.topic_folder')
            FROM host_threads h JOIN threads t ON t.id=h.thread WHERE h.thread<?1 AND t.archived=0 AND h.trashed IS NULL AND t.updated>=?2
            AND NOT EXISTS(SELECT 1 FROM native_workers WHERE child=h.thread OR parent=h.thread)
            AND EXISTS(SELECT 1 FROM lines WHERE thread=h.thread AND state='')
            ORDER BY h.thread DESC LIMIT 8").map_err(db_error)?;
        let mut rows = stmt
            .query(params![self.cursor, self.filters.since])
            .map_err(db_error)?;
        let started = out.bytes;
        for _ in 0..8 {
            if self.keyword.is_none() {
                let Some(row) = rows.next().map_err(db_error)? else {
                    return Ok(true);
                };
                self.checked += 1;
                if self.checked > 65536 {
                    return Err(TOO_LARGE.into());
                }
                self.cursor = row.get(0).map_err(db_error)?;
                let title: String = row.get(2).map_err(db_error)?;
                let folder: Option<String> = row.get(3).map_err(db_error)?;
                if folder.is_some_and(|v| self.filters.folders.contains(&v))
                    || (!self.filters.keyword.is_empty()
                        && title.to_lowercase().contains(&self.filters.keyword))
                {
                    continue;
                }
                self.keyword = Some((self.cursor, row.get(1).map_err(db_error)?, 0));
            }
            let (thread, id, cursor) = self.keyword.as_mut().ok_or(CHANGED)?;
            if !self.filters.keyword.is_empty() {
                let mut stmt=db.db.prepare("SELECT id,length(CAST(body AS BLOB)),body FROM lines WHERE thread=? AND id>? ORDER BY id LIMIT 32").map_err(db_error)?;
                let mut lines = stmt.query(params![*thread, *cursor]).map_err(db_error)?;
                let mut matched = false;
                let mut n = 0;
                while let Some(line) = lines.next().map_err(db_error)? {
                    out.budget(line.get(1).map_err(db_error)?)?;
                    *cursor = line.get(0).map_err(db_error)?;
                    if line
                        .get::<_, String>(2)
                        .map_err(db_error)?
                        .to_lowercase()
                        .contains(&self.filters.keyword)
                    {
                        matched = true;
                        break;
                    }
                    n += 1;
                    if out.bytes - started >= MAX_ROW / 2 {
                        return Ok(false);
                    }
                }
                if matched {
                    self.keyword = None;
                    return Ok(false);
                }
                if n == 32 {
                    return Ok(false);
                }
            }
            let (size,updated):(usize,i64)=db.db.query_row("SELECT (SELECT COALESCE(SUM(size),0) FROM (SELECT length(CAST(body AS BLOB)) size FROM lines WHERE thread=? AND state='' ORDER BY id DESC LIMIT 8)),updated FROM threads WHERE id=?",params![*thread,*thread],|r|Ok((r.get(0)?,r.get(1)?))).map_err(db_error)?;
            out.budget(size)?;
            match db.draft_source(id) {
                Ok(mut src) => {
                    src.updated = updated;
                    src.text.truncate(utf16_prefix(&src.text, 600).len());
                    out.add(src)?;
                }
                Err(e) if e == "transcript_too_large" => return Err(TOO_LARGE.into()),
                Err(e) if e.starts_with("无法读写") => return Err(e),
                Err(_) => {}
            }
            self.keyword = None;
            if out.bytes - started >= MAX_ROW / 2 {
                break;
            }
        }
        Ok(false)
    }
}
