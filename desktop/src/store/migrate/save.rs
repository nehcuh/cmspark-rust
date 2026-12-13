//! Stage all file content before BEGIN IMMEDIATE. Only exclusive renames,
//! identity checks and database changes remain in the atomic publish step.
use super::*;
use crate::store::review_labels::ReviewLabels;
use rusqlite::{ErrorCode, Transaction, TransactionBehavior};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub(super) fn known(db: &Connection) -> rusqlite::Result<HashMap<String, String>> {
    let present: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='archive_imports')",
        [],
        |r| r.get(0),
    )?;
    if !present {
        return Ok(HashMap::new());
    }
    let mut q = db.prepare("SELECT origin,revision FROM archive_imports")?;
    q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
}

pub(super) fn can_import_connection(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM preferences WHERE k IN ('base','model'))",
        [],
        |r| r.get(0),
    )
}

const BUDGET: Duration = Duration::from_secs(5);
const SLICE: Duration = Duration::from_millis(40);

// rusqlite 0.32.1 defaults to 5000 ms. Preserve that contention budget on the
// dedicated worker, polling cancellation between short waits. Only reads,
// BEGIN and COMMIT use this helper. The body of a write transaction runs once.
fn wait<T>(
    db: &Connection,
    stop: &AtomicBool,
    cancel: &str,
    error: &str,
    verify: impl Fn() -> Result<()>,
    mut op: impl FnMut() -> rusqlite::Result<T>,
) -> Result<T> {
    struct Restore<'a>(&'a Connection);
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            let _ = self.0.busy_timeout(BUDGET);
        }
    }
    let deadline = Instant::now() + BUDGET;
    // A SQLite-internal sleep can finish a pending COMMIT after cancellation.
    // Use one nonblocking attempt per poll for this worker only. The outer
    // loop owns the full 5 s budget and revalidates before every retry.
    db.busy_timeout(Duration::ZERO).map_err(|_| error)?;
    let _restore = Restore(db);
    loop {
        if stop.load(Ordering::Acquire) {
            return Err(cancel.into());
        }
        verify()?;
        if stop.load(Ordering::Acquire) {
            return Err(cancel.into());
        }
        match op() {
            Ok(value) => return Ok(value),
            Err(e)
                if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(SLICE.min(deadline.saturating_duration_since(Instant::now())))
            }
            Err(_) => return Err(error.into()),
        }
    }
}

pub(super) fn read<T>(
    db: &Connection,
    stop: &AtomicBool,
    query: impl FnMut() -> rusqlite::Result<T>,
) -> Result<T> {
    wait(db, stop, CANCEL, WRITE, || Ok(()), query)
}

pub(in crate::store) fn transaction<T>(
    db: &Connection,
    stop: &AtomicBool,
    cancel: &str,
    error: &str,
    write: impl FnOnce(&Transaction<'_>) -> Result<T>,
    validate: impl Fn(&T) -> Result<()>,
) -> Result<T> {
    let tx = wait(
        db,
        stop,
        cancel,
        error,
        || Ok(()),
        || Transaction::new_unchecked(db, TransactionBehavior::Immediate),
    )?;
    if stop.load(Ordering::Acquire) {
        return Err(cancel.into());
    }
    let value = write(&tx)?;
    // SQLITE_BUSY leaves the transaction active. Retry COMMIT only, never
    // repeat the inserts/renames. Dropping an active tx rolls back on cancel.
    wait(
        &tx,
        stop,
        cancel,
        error,
        || validate(&value),
        || tx.execute_batch("COMMIT"),
    )?;
    Ok(value)
}

struct Asset {
    kind: &'static str,
    label: String,
    ext: String,
    archive_only: bool,
    link_previous: bool,
    labels: Option<ReviewLabels>,
    stage: stage::Staged,
}

struct Prepared {
    key: String,
    revision: String,
    thread: Option<String>,
    started: i64,
    title: String,
    assets: Vec<Asset>,
}

impl Prepared {
    fn new(item: Item<Meeting>, output: &Arc<Output>, stop: &AtomicBool) -> Result<Self> {
        check(stop)?;
        let data = item.data;
        let mut assets = Vec::new();
        let count = data.recordings.len();
        for (index, recording) in data.recordings.into_iter().enumerate() {
            check(stop)?;
            let stage = recording.staged.ok_or(WRITE)?;
            #[cfg(target_os = "macos")]
            let playable = recording.ext != "webm" || stage.playable_webm(stop)?;
            #[cfg(not(target_os = "macos"))]
            let playable = recording.ext != "webm";
            let archive_only = recording.partial || !playable;
            let label = if recording.partial {
                "旧版未完整录制"
            } else if archive_only && !cfg!(target_os = "macos") {
                "旧版 WebM 录制，仅归档"
            } else if archive_only {
                "旧版音轨未通过校验，仅归档"
            } else {
                "旧版录制"
            };
            assets.push(Asset {
                kind: "Import",
                label: format!("{label} {}", index + 1),
                archive_only,
                ext: recording.ext,
                link_previous: false,
                labels: None,
                stage,
            });
        }
        let has_transcript = data.transcript.is_some();
        if let Some(text) = data.transcript {
            assets.push(Asset {
                kind: "Transcribe",
                label: "旧版转写".into(),
                archive_only: false,
                ext: "txt".into(),
                // No single recording can claim a whole multi-file transcript.
                link_previous: count == 1,
                labels: Some(ReviewLabels::new(&text, &data.labels)?),
                stage: output.text(&text, stop)?,
            });
        }
        if let Some(notes) = data.minutes {
            let label = if data.stale {
                "旧版纪要，原文有更新"
            } else {
                "旧版纪要"
            };
            assets.push(Asset {
                kind: "Minutes",
                label: label.into(),
                archive_only: false,
                ext: "md".into(),
                link_previous: has_transcript,
                labels: None,
                stage: output.text(&notes, stop)?,
            });
        }
        Ok(Self {
            key: item.key,
            revision: item.revision,
            thread: data.thread,
            started: data.started,
            title: data.title,
            assets,
        })
    }

    fn save(&mut self, tx: &Transaction<'_>, stop: &AtomicBool) -> Result<()> {
        check(stop)?;
        tx.execute(
            "INSERT INTO archive_imports(origin,revision,source_thread) VALUES (?,?,?)",
            params![self.key, self.revision, self.thread],
        )
        .map_err(|_| WRITE)?;
        let mut previous = None;
        for asset in &mut self.assets {
            check(stop)?;
            let name = format!("{}.{}", Uuid::new_v4(), asset.ext);
            asset.stage.publish(&name)?;
            let detail = format!("{} · {}", self.title, asset.label);
            let parent = if asset.link_previous { previous } else { None };
            tx.execute(
                "INSERT INTO native_jobs(kind,parent,started,state,file,detail,archive_only)
                 VALUES (?,?,?,'done',?,?,?)",
                params![
                    asset.kind,
                    parent,
                    self.started,
                    name,
                    detail,
                    asset.archive_only
                ],
            )
            .map_err(|_| WRITE)?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO archive_assets(origin,job) VALUES (?,?)",
                params![self.key, id],
            )
            .map_err(|_| WRITE)?;
            if let Some(labels) = &asset.labels {
                labels.save(tx, id, None)?;
            }
            previous = Some(id);
        }
        Ok(())
    }
}

fn dialog(tx: &Transaction<'_>, item: Item<Dialog>, stop: &AtomicBool) -> Result<()> {
    let dialog = item.data;
    tx.execute(
        "INSERT INTO threads(title,updated,archived) VALUES (?,?,?)",
        params![dialog.title, dialog.updated, dialog.archived],
    )
    .map_err(|_| WRITE)?;
    let id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO archive_imports(origin,revision,thread) VALUES (?,?,?)",
        params![item.key, item.revision, id],
    )
    .map_err(|_| WRITE)?;
    let mut insert = tx
        .prepare_cached("INSERT INTO lines(thread,user,body,state) VALUES (?,1,?,''),(?,0,?,?)")
        .map_err(|_| WRITE)?;
    for turn in dialog.turns {
        check(stop)?;
        insert
            .execute(params![id, turn.user, id, turn.answer, turn.state])
            .map_err(|_| WRITE)?;
    }
    Ok(())
}

pub(super) fn commit(
    db: &Connection,
    batch: Batch,
    output: Option<&Arc<Output>>,
    stop: &AtomicBool,
    verify: impl Fn() -> Result<()>,
) -> Result<Counts> {
    check(stop)?;
    let mut meetings = Vec::new();
    for item in batch.meetings {
        meetings.push(Prepared::new(item, output.ok_or(WRITE)?, stop)?);
    }
    let validate = || {
        check(stop)?;
        verify()?;
        if let Some(output) = output {
            output.check()?;
        }
        Ok::<(), String>(())
    };
    validate()?;
    let mut meetings = transaction(
        db,
        stop,
        CANCEL,
        WRITE,
        |tx| {
            validate()?;
            tx.execute_batch(
                "
            CREATE TABLE IF NOT EXISTS archive_imports (
              origin TEXT PRIMARY KEY, revision TEXT NOT NULL,
              thread INTEGER REFERENCES threads(id) ON DELETE SET NULL,
              source_thread TEXT
            );
            CREATE TABLE IF NOT EXISTS archive_assets (
              origin TEXT NOT NULL REFERENCES archive_imports(origin),
              job INTEGER PRIMARY KEY REFERENCES native_jobs(id) ON DELETE CASCADE
            );",
            )
            .map_err(|_| WRITE)?;
            if batch.counts.transcripts > 0 {
                ReviewLabels::prepare(tx)?;
            }
            for item in batch.dialogs {
                check(stop)?;
                dialog(tx, item, stop)?;
            }
            for meeting in &mut meetings {
                meeting.save(tx, stop)?;
            }
            if let Some((base, model)) = &batch.counts.connection {
                if !can_import_connection(tx).map_err(|_| WRITE)? {
                    return Err(CHANGED.into());
                }
                tx.execute(
                    "INSERT INTO preferences(k,v) VALUES ('base',?),('model',?)",
                    params![base, model],
                )
                .map_err(|_| WRITE)?;
            }
            Ok(meetings)
        },
        |meetings| {
            validate()?;
            for meeting in meetings {
                for asset in &meeting.assets {
                    check(stop)?;
                    asset.stage.verify()?;
                }
            }
            Ok(())
        },
    )?;
    for meeting in &mut meetings {
        for asset in &mut meeting.assets {
            asset.stage.finish();
        }
    }
    Ok(batch.counts)
}
