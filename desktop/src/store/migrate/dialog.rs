//! A thread receipt covers the chat, its restrictions and source timestamps.
//! Older receipts only covered the text. Recover those in place only after
//! explicit re-selection, a matching receipt and a matching local prefix.
use super::*;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Value, json};

#[derive(Serialize)]
pub(super) struct Stamp {
    asked: i64,
    pub answered: i64,
    pub missing: bool,
}

impl Stamp {
    pub fn new(at: i64, missing: bool) -> Self {
        Self {
            asked: at,
            answered: at,
            missing,
        }
    }
}

// Fixed, audited intersection of the original companion browser catalog and
// its narrower native implementations. Never import MCP names, wildcards,
// host tools, credentials, a lease, or a switch enabling tool execution.
const SHARED: &[&str] = &[
    "list_tabs",
    "get_interactive_snapshot",
    "create_tab",
    "close_tab",
    "navigate",
    "get_page_text",
    "get_element_info",
    "click",
    "dblclick",
    "type",
    "fill_form",
    "scroll",
    "press_key",
    "hover",
    "select_option",
    "drag_and_drop",
    "wait_for",
];

#[derive(Serialize)]
pub(super) struct Access {
    created: i64,
    updated: i64,
    readonly: bool,
    limit: Option<Vec<String>>,
}

impl Access {
    pub fn new(
        created: i64,
        updated: i64,
        policy: Option<&str>,
        limit: Option<Vec<String>>,
    ) -> Result<Self> {
        let readonly = match policy {
            Some("plan_readonly") => true,
            None | Some("default") => false,
            _ => return Err(INVALID.into()),
        };
        let limit = limit.map(|mut tools| {
            tools.retain(|name| SHARED.contains(&name.as_str()));
            tools.sort_unstable();
            tools.dedup();
            tools
        });
        Ok(Self {
            created,
            updated,
            readonly,
            limit,
        })
    }

    fn tighten(&self, previous: &str) -> Result<String> {
        let mut data: Value = serde_json::from_str(previous).map_err(|_| WRITE)?;
        if !data.is_object() {
            return Err(WRITE.into());
        }
        if self.readonly {
            data["execution_policy"] = json!("plan_readonly");
        }
        if let Some(cap) = &self.limit {
            let old = &data["tool_whitelist"];
            data["tool_whitelist"] = Value::Array(
                cap.iter()
                    .filter(|tool| {
                        old.is_null()
                            || old
                                .as_array()
                                .is_some_and(|a| a.iter().any(|v| v == tool.as_str()))
                    })
                    .map(|s| json!(s))
                    .collect(),
            );
        }
        Ok(data.to_string())
    }
}

// V1 retained neither the original cap nor attachment evidence. Fail closed
// before serving requests. A versioned receipt prevents overriding a later
// explicit user gesture on subsequent launches. No old directory is opened.
pub(in crate::store) fn protect_legacy_imports(db: &Connection) -> rusqlite::Result<()> {
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='archive_imports')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(
        "
        UPDATE host_threads SET metadata=json_set(metadata,
          '$.execution_policy','plan_readonly','$.tool_whitelist',json('[]'))
          WHERE thread IN (SELECT thread FROM archive_imports WHERE length(revision)=64);
        INSERT OR IGNORE INTO host_files(line,digest)
          SELECT l.id,'archive:unknown' FROM archive_imports a
          JOIN lines l ON l.thread=a.thread JOIN host_messages m ON l.id=m.line
          WHERE length(a.revision)=64 AND l.user=1 AND m.submission IS NULL;
        UPDATE archive_imports SET revision='pending:'||revision
          WHERE thread IS NOT NULL AND length(revision)=64;",
    )?;
    tx.commit()
}

// Bind each old row to the original user/assistant position and text. A local
// rename or appended conversation is harmless. Never infer IDs arithmetically.
fn original(
    db: &Connection,
    key: &str,
    receipt: &str,
    dialog: &Dialog,
    stop: &AtomicBool,
) -> rusqlite::Result<Option<(i64, Vec<i64>)>> {
    let Some(id) = db
        .query_row(
            "SELECT h.thread FROM archive_imports a JOIN host_threads h ON h.thread=a.thread
         WHERE origin=? AND revision=? AND h.trashed IS NULL",
            params![key, receipt],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let mut q = db.prepare_cached(
        "SELECT l.id,l.user,l.body,l.state,m.submission IS NULL
         FROM lines l JOIN host_messages m ON m.line=l.id WHERE l.thread=? ORDER BY l.id",
    )?;
    let mut rows = q.query([id])?;
    let mut ids = Vec::with_capacity(dialog.turns.len() * 2);
    for turn in &dialog.turns {
        for (user, body, state) in [(true, &turn.user, ""), (false, &turn.answer, turn.state)] {
            let Some(r) = rows.next()? else {
                return Ok(None);
            };
            if stop.load(Ordering::Acquire)
                || r.get::<_, bool>(1)? != user
                || r.get::<_, String>(2)? != *body
                || r.get::<_, String>(3)? != state
                || !r.get::<_, bool>(4)?
            {
                return Ok(None);
            }
            ids.push(r.get(0)?);
        }
    }
    Ok(Some((id, ids)))
}

pub(super) fn queue(
    scan: &mut source::Scan<'_>,
    db: &Connection,
    key: String,
    mut data: Dialog,
    visible: usize,
) -> Result<Option<String>> {
    let prior = hash(&serde_json::to_vec(&data).map_err(|_| INVALID)?);
    let stamps: Vec<_> = data.turns.iter().map(|turn| &turn.stamp).collect();
    let revision = format!(
        "thread2:{}",
        hash(&serde_json::to_vec(&(&prior, &data.access, stamps)).map_err(|_| INVALID)?)
    );
    let needs_index = index::missing(scan, &key, &data.index)?;
    if !needs_index {
        data.index.clear();
    }
    let counts = &mut scan.batch.counts;
    if let Some(previous) = scan.known.get(&key) {
        if previous == &revision {
            counts.duplicates += 1;
            // Previous builds retained the transcript but not its search
            // fields. Never repair a retired or locally replaced transcript.
            if needs_index
                && save::read(db, scan.stop, || {
                    original(db, &key, previous, &data, scan.stop)
                })?
                .is_some()
            {
                counts.indexed_threads += 1;
                data.previous = Some(previous.clone());
                scan.batch.dialogs.push(Item {
                    key,
                    revision: revision.clone(),
                    data,
                });
            }
            return Ok(Some(revision));
        }
        if previous.strip_prefix("pending:") != Some(prior.as_str())
            || save::read(db, scan.stop, || {
                original(db, &key, previous, &data, scan.stop)
            })?
            .is_none()
        {
            counts.conflicts += 1;
            return Ok(None);
        }
        data.previous = Some(previous.clone());
        counts.repaired_threads += 1;
    } else {
        counts.threads += 1;
        counts.messages += visible;
    }
    counts.limited_threads += usize::from(data.access.readonly || data.access.limit.is_some());
    counts.indexed_threads += usize::from(needs_index);
    counts.missing_files += data.turns.iter().filter(|t| t.stamp.missing).count();
    scan.batch.dialogs.push(Item {
        key,
        revision: revision.clone(),
        data,
    });
    Ok(Some(revision))
}

pub(super) fn save(tx: &Transaction<'_>, item: Item<Dialog>, stop: &AtomicBool) -> Result<()> {
    let d = item.data;
    let (id, ids) = if let Some(old) = &d.previous {
        let (id, ids) = original(tx, &item.key, old, &d, stop)
            .map_err(|_| WRITE)?
            .ok_or(CHANGED)?;
        if *old == item.revision {
            return index::save(tx, &item.key, id, ids.len(), d.index);
        }
        tx.execute(
            "UPDATE archive_imports SET revision=? WHERE origin=? AND revision=?",
            params![item.revision, item.key, old],
        )
        .map_err(|_| WRITE)?;
        (id, ids)
    } else {
        tx.execute(
            "INSERT INTO threads(title,updated,archived) VALUES (?,?,?)",
            params![d.title, d.access.updated, d.archived],
        )
        .map_err(|_| WRITE)?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO archive_imports(origin,revision,thread) VALUES (?,?,?)",
            params![item.key, item.revision, id],
        )
        .map_err(|_| WRITE)?;
        let mut insert = tx
            .prepare_cached(
                "INSERT INTO lines(thread,user,body,state) VALUES (?,?,?,?) RETURNING id",
            )
            .map_err(|_| WRITE)?;
        let mut ids = Vec::with_capacity(d.turns.len() * 2);
        for t in &d.turns {
            check(stop)?;
            for (user, body, state) in [(true, &t.user, ""), (false, &t.answer, t.state)] {
                ids.push(
                    insert
                        .query_row(params![id, user, body, state], |r| r.get(0))
                        .map_err(|_| WRITE)?,
                );
            }
        }
        (id, ids)
    };
    let previous: String = tx
        .query_row(
            "SELECT metadata FROM host_threads WHERE thread=?",
            [id],
            |r| r.get(0),
        )
        .map_err(|_| WRITE)?;
    tx.execute(
        "UPDATE host_threads SET metadata=?,created=? WHERE thread=?",
        params![d.access.tighten(&previous)?, d.access.created, id],
    )
    .map_err(|_| WRITE)?;
    let mut stamp = tx
        .prepare_cached("UPDATE host_messages SET created=? WHERE line=?")
        .map_err(|_| WRITE)?;
    for (t, lines) in d.turns.iter().zip(ids.as_chunks::<2>().0) {
        check(stop)?;
        for (line, at) in [(lines[0], t.stamp.asked), (lines[1], t.stamp.answered)] {
            if stamp.execute(params![at, line]).map_err(|_| WRITE)? != 1 {
                return Err(WRITE.into());
            }
        }
        if d.previous.is_some() {
            tx.execute(
                "DELETE FROM host_files WHERE line=? AND digest='archive:unknown'",
                [lines[0]],
            )
            .map_err(|_| WRITE)?;
        }
        if t.stamp.missing {
            tx.execute(
                "INSERT OR IGNORE INTO host_files(line,digest) VALUES (?,'archive:missing')",
                [lines[0]],
            )
            .map_err(|_| WRITE)?;
        }
    }
    index::save(tx, &item.key, id, ids.len(), d.index)
}
