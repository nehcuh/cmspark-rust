//! Stage all file content before BEGIN IMMEDIATE. Only exclusive renames,
//! identity checks and database changes remain in the atomic publish step.
use super::*;
use crate::store::review_labels::ReviewLabels;
use rusqlite::{ErrorCode, Transaction, TransactionBehavior};
use std::time::{Duration, Instant};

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
                #[cfg(test)]
                tests::observed_busy(db);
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
    archive_only: bool,
    link_parent: bool,
    labels: Option<ReviewLabels>,
    stage: recovery::Pending,
}

struct Prepared {
    visual_digest: Option<String>,
    key: String,
    revision: String,
    thread: Option<String>,
    owner: Option<ownership::Incarnation>,
    started: i64,
    title: String,
    assets: Vec<Asset>,
    supplement: Option<(String, String, bool)>,
}

impl Prepared {
    fn visual(
        item: Item<Visual>,
        output: &recovery::Journal<'_>,
        stop: &AtomicBool,
    ) -> Result<Self> {
        let data = item.data;
        let digest = hash(data.attachment.as_bytes());
        let asset = Asset {
            kind: "Visual",
            label: if data.recovered {
                "画面文字 · 部分恢复 · 只读"
            } else {
                "旧版画面文字 · 只读"
            }
            .into(),
            archive_only: false,
            link_parent: true,
            labels: None,
            stage: output.text("txt", &data.attachment, stop)?,
        };
        Ok(Self {
            key: item.key,
            revision: item.revision,
            thread: None,
            owner: None,
            started: data.started,
            title: data.title,
            assets: vec![asset],
            supplement: data
                .family
                .map(|(origin, receipt)| (origin, receipt, false)),
            visual_digest: Some(digest),
        })
    }
    fn new(item: Item<Meeting>, output: &recovery::Journal<'_>, stop: &AtomicBool) -> Result<Self> {
        check(stop)?;
        let data = item.data;
        let mut assets = Vec::new();
        let count = data.recordings.len();
        for (index, recording) in data.recordings.into_iter().enumerate() {
            check(stop)?;
            let stage = recording.staged.ok_or(WRITE)?;
            let archive_only = recording.partial
                || (recording.ext == "webm" && !stage.file.playable_webm(stop)?);
            let label = if recording.partial {
                "旧版未完整录制"
            } else if archive_only {
                "旧版音轨未通过校验，仅归档"
            } else {
                "旧版录制"
            };
            assets.push(Asset {
                kind: "Import",
                label: format!("{label} {}", index + 1),
                archive_only,
                link_parent: false,
                labels: None,
                stage,
            });
        }
        if let Some(raw) = data.original {
            assets.push(Asset {
                kind: "Transcribe",
                label: "旧版识别原稿".into(),
                archive_only: false,
                link_parent: count == 1 || data.supplement.as_ref().is_some_and(|s| s.2),
                labels: Some(ReviewLabels::new(&raw.text, &raw.labels)?),
                stage: output.text("txt", &raw.text, stop)?,
            });
        }
        let has_transcript = data.transcript.is_some();
        if let Some(text) = data.transcript {
            assets.push(Asset {
                kind: "Transcribe",
                label: "旧版转写".into(),
                archive_only: false,
                // No single recording can claim a whole multi-file transcript.
                link_parent: count == 1,
                labels: Some(ReviewLabels::new(&text, &data.labels)?),
                stage: output.text("txt", &text, stop)?,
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
                link_parent: has_transcript,
                labels: None,
                stage: output.text("md", &notes, stop)?,
            });
        }
        Ok(Self {
            visual_digest: None,
            key: item.key,
            revision: item.revision,
            thread: data.thread,
            owner: data.owner,
            started: data.started,
            title: data.title,
            assets,
            supplement: data.supplement,
        })
    }

    fn save(&mut self, tx: &Transaction<'_>, stop: &AtomicBool) -> Result<()> {
        check(stop)?;
        tx.execute(
            "INSERT INTO archive_imports(origin,revision,source_thread) VALUES (?,?,?)",
            params![self.key, self.revision, self.thread],
        )
        .map_err(|_| WRITE)?;
        if let Some(owner) = &self.owner {
            owner.bind(tx, &self.key)?;
        }
        let (family, mut recording) = if let Some((origin, revision, _)) = &self.supplement {
            // Recheck the prior receipt under the write transaction. Do
            // not overwrite a previous job, its labels, or its parent.
            let valid:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM archive_imports i JOIN archive_assets a ON a.origin=i.origin
                    WHERE i.origin=? AND i.revision=?)",params![origin,revision],|r|r.get(0)).map_err(|_|WRITE)?;
            if !valid {
                return Err(CHANGED.into());
            }
            let hidden: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM archive_assets a
                JOIN native_jobs j ON j.id=a.job WHERE a.origin=? AND j.state IN ('archived','purging'))",
                    [origin],
                    |r| r.get(0),
                )
                .map_err(|_| WRITE)?;
            if hidden {
                return Err("请先恢复已归档的旧会议，再补入原稿或画面文字。".into());
            }
            let single:Option<i64>=tx.query_row(
                "SELECT CASE WHEN count(*)=1 THEN min(j.id) END FROM archive_assets a
                    JOIN native_jobs j ON j.id=a.job WHERE a.origin=? AND j.kind='Import' AND j.state='done'",
                [origin],|r|r.get(0)).map_err(|_|WRITE)?;
            (origin, single)
        } else {
            (&self.key, None)
        };
        let mut transcript = None;
        for asset in &mut self.assets {
            check(stop)?;
            let name = &asset.stage.name;
            asset.stage.file.publish(name)?;
            #[cfg(test)]
            tests::recovery::interrupt("published");
            let detail = format!("{} · {}", self.title, asset.label);
            let parent = match (asset.link_parent, asset.kind) {
                (true, "Visual") => tx
                    .query_row(
                        "SELECT max(j.id) FROM archive_assets a JOIN native_jobs j ON a.job=j.id
                        WHERE a.origin=? AND j.kind='Transcribe' AND j.state='done'",
                        [family],
                        |r| r.get::<_, Option<i64>>(0),
                    )
                    .map_err(|_| WRITE)?
                    .or(recording),
                (true, "Transcribe") => recording,
                (true, "Minutes") => transcript,
                _ => None,
            };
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
            if let Some(digest) = &self.visual_digest {
                tx.execute(
                    "INSERT INTO archive_visual_text(job,digest) VALUES(?,?)",
                    params![id, digest],
                )
                .map_err(|_| WRITE)?;
            }
            tx.execute(
                "INSERT INTO archive_assets(origin,job,receipt) VALUES (?,?,?)",
                params![family, id, self.key],
            )
            .map_err(|_| WRITE)?;
            if let Some(labels) = &asset.labels {
                labels.save(tx, id, transcript.map(|id| id as u64))?;
            }
            match asset.kind {
                "Transcribe" => transcript = Some(id),
                "Import" => recording = Some(id),
                _ => {}
            }
        }
        Ok(())
    }
}

pub(super) fn commit(
    db: &Connection,
    batch: Batch,
    output: Option<&recovery::Journal<'_>>,
    stop: &AtomicBool,
    verify: impl Fn() -> Result<()>,
) -> Result<Counts> {
    check(stop)?;
    let mut meetings = Vec::new();
    for item in batch.meetings {
        meetings.push(Prepared::new(item, output.ok_or(WRITE)?, stop)?);
    }
    for item in batch.visuals {
        meetings.push(Prepared::visual(item, output.ok_or(WRITE)?, stop)?);
    }
    let validate = || {
        check(stop)?;
        verify()?;
        if let Some(output) = output {
            output.output.check()?;
        }
        Ok::<(), String>(())
    };
    validate()?;
    #[cfg(test)]
    {
        tests::recovery::interrupt("staged");
        tests::observed_staging();
    }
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
              job INTEGER PRIMARY KEY REFERENCES native_jobs(id) ON DELETE CASCADE,
              receipt TEXT REFERENCES archive_imports(origin)
            );
            CREATE TABLE IF NOT EXISTS archive_meeting_dialogs (
              origin TEXT PRIMARY KEY REFERENCES archive_imports(origin) ON DELETE CASCADE,
              meeting_revision TEXT NOT NULL,
              public_id TEXT NOT NULL REFERENCES host_threads(public_id) ON DELETE CASCADE,
              created INTEGER NOT NULL, dialog_revision TEXT NOT NULL
            );",
            )
            .map_err(|_| WRITE)?;
            if !tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('archive_assets') WHERE name='receipt')", [], |r| r.get::<_, bool>(0)).map_err(|_|WRITE)? {
                tx.execute_batch("ALTER TABLE archive_assets ADD COLUMN receipt TEXT REFERENCES archive_imports(origin)").map_err(|_|WRITE)?;
            }
            if batch.counts.transcripts > 0 {
                ReviewLabels::prepare(tx)?;
            }
            if batch.counts.visual_frames > 0 {
                tx.execute_batch(
                    "CREATE TABLE IF NOT EXISTS archive_visual_text (
                    job INTEGER PRIMARY KEY REFERENCES native_jobs(id) ON DELETE CASCADE,
                    digest TEXT NOT NULL
                );",
                )
                .map_err(|_| WRITE)?;
            }
            for item in batch.dialogs {
                check(stop)?;
                dialog::save(tx, item, stop)?;
            }
            batch.groups.commit(tx, stop)?;
            for meeting in &mut meetings {
                meeting.save(tx, stop)?;
            }
            #[cfg(test)]
            tests::recovery::interrupt("before_commit");
            batch.counts.preferences.insert(tx).map_err(|_| WRITE)?;
            if let Some((base, model)) = &batch.counts.connection {
                if !can_import_connection(tx).map_err(|_| WRITE)? {
                    return Err(CHANGED.into());
                }
                Store::invalidate_unbound_legacy_in(tx).map_err(|_| WRITE)?;
                Store::write_pref_in(tx, "base", base).map_err(|_| WRITE)?;
                Store::write_pref_in(tx, "model", model).map_err(|_| WRITE)?;
            }
            Ok(meetings)
        },
        |meetings| {
            validate()?;
            for meeting in meetings {
                for asset in &meeting.assets {
                    check(stop)?;
                    asset.stage.file.verify()?;
                }
            }
            Ok(())
        },
    )?;
    #[cfg(test)]
    tests::recovery::interrupt("committed");
    for meeting in &mut meetings {
        for asset in &mut meeting.assets {
            asset.stage.file.finish();
        }
    }
    Ok(batch.counts)
}
