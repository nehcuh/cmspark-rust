//! The journal and every local row commit in one SQLite transaction. Publish
//! new UUID files without replacement. On error remove only our own inodes.
use super::*;
use rusqlite::Transaction;
use std::io::Write;
use uuid::Uuid;

pub(super) fn known(db: &Connection) -> Result<HashMap<String, String>> {
    let present:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='archive_imports')",[],|r|r.get(0))
        .map_err(|_|WRITE)?;
    if !present {
        return Ok(HashMap::new());
    }
    let mut q = db
        .prepare("SELECT origin,revision FROM archive_imports")
        .map_err(|_| WRITE)?;
    q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|_| WRITE)?
        .collect::<rusqlite::Result<_>>()
        .map_err(|_| WRITE.into())
}

pub(super) fn can_import_connection(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM preferences WHERE k IN ('base','model'))",
        [],
        |r| r.get(0),
    )
    .map_err(|_| WRITE.into())
}

#[derive(Default)]
pub(in crate::store) struct Published(Vec<(PathBuf, u64, u64)>);

impl Published {
    pub(in crate::store) fn finish(&mut self) {
        self.0.clear();
    }

    pub(in crate::store) fn place(&mut self, file: NamedTempFile, path: PathBuf) -> Result<()> {
        let meta = file.as_file().metadata().map_err(|_| WRITE)?;
        file.persist_noclobber(&path).map_err(|_| WRITE)?;
        self.0.push((path, meta.dev(), meta.ino()));
        Ok(())
    }
}

impl Drop for Published {
    fn drop(&mut self) {
        for (path, dev, ino) in self.0.drain(..) {
            if path
                .symlink_metadata()
                .is_ok_and(|m| m.dev() == dev && m.ino() == ino)
            {
                let _ = fs::remove_file(path);
            }
        }
    }
}

struct Writer<'a> {
    tx: &'a Transaction<'a>,
    published: &'a mut Published,
    output: &'a Path,
    started: i64,
    origin: &'a str,
    title: &'a str,
}

impl Writer<'_> {
    fn add(
        &mut self,
        kind: &str,
        parent: Option<i64>,
        extension: &str,
        label: &str,
        file: NamedTempFile,
    ) -> Result<i64> {
        let name = format!("{}.{extension}", Uuid::new_v4());
        self.published.place(file, self.output.join(&name))?;
        let detail = format!("{} · {label}", self.title);
        self.tx.execute("INSERT INTO native_jobs(kind,parent,started,state,file,detail) VALUES (?,?,?,'done',?,?)",
            params![kind,parent,self.started,name,detail]).map_err(|_|WRITE)?;
        let id = self.tx.last_insert_rowid();
        self.tx
            .execute(
                "INSERT INTO archive_assets(origin,job) VALUES (?,?)",
                params![self.origin, id],
            )
            .map_err(|_| WRITE)?;
        Ok(id)
    }

    fn text(&self, body: &str) -> Result<NamedTempFile> {
        let mut file = NamedTempFile::new_in(self.output).map_err(|_| WRITE)?;
        file.write_all(body.as_bytes()).map_err(|_| WRITE)?;
        file.as_file().sync_all().map_err(|_| WRITE)?;
        Ok(file)
    }

    fn meeting(&mut self, data: Meeting, stop: &AtomicBool) -> Result<()> {
        let mut source = None;
        let count = data.recordings.len();
        for (index, recording) in data.recordings.into_iter().enumerate() {
            check(stop)?;
            let label = if recording.partial {
                "旧版未完整录制"
            } else {
                "旧版录制"
            };
            let id = self.add(
                "Import",
                None,
                &recording.ext,
                &format!("{label} {}", index + 1),
                recording.staged.ok_or(WRITE)?,
            )?;
            // Multiple captures belong to the same meeting, but no individual
            // capture alone can claim to be the source of its entire transcript.
            if count == 1 {
                source = Some(id);
            }
        }
        let mut transcript = None;
        if let Some(text) = data.transcript {
            check(stop)?;
            let id = self.add("Transcribe", source, "txt", "旧版转写", self.text(&text)?)?;
            super::super::speakers::remember(self.tx, id, None, &text, &data.labels)?;
            transcript = Some(id);
        }
        if let Some(notes) = data.minutes {
            check(stop)?;
            let label = if data.stale {
                "旧版纪要，原文有更新"
            } else {
                "旧版纪要"
            };
            self.add("Minutes", transcript, "md", label, self.text(&notes)?)?;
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

pub(super) fn commit(target: &mut Target, batch: Batch, stop: &AtomicBool) -> Result<Counts> {
    check(stop)?;
    let mut published = Published::default();
    let tx = target
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| WRITE)?;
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
    for item in batch.dialogs {
        check(stop)?;
        dialog(&tx, item, stop)?;
    }
    for item in batch.meetings {
        check(stop)?;
        let data = item.data;
        tx.execute(
            "INSERT INTO archive_imports(origin,revision,source_thread) VALUES (?,?,?)",
            params![item.key, item.revision, data.thread],
        )
        .map_err(|_| WRITE)?;
        let title = data.title.clone();
        let mut writer = Writer {
            tx: &tx,
            published: &mut published,
            output: target.output.as_deref().ok_or(WRITE)?,
            started: data.started,
            origin: &item.key,
            title: &title,
        };
        writer.meeting(data, stop)?;
    }
    if let Some((base, model)) = &batch.counts.connection {
        if !can_import_connection(&tx)? {
            return Err(CHANGED.into());
        }
        tx.execute(
            "INSERT INTO preferences(k,v) VALUES ('base',?),('model',?)",
            params![base, model],
        )
        .map_err(|_| WRITE)?;
    }
    check(stop)?;
    tx.commit().map_err(|_| WRITE)?;
    published.finish();
    Ok(batch.counts)
}
