//! The workspace already holds native.lock exclusively for the lifetime of
//! all workers. Journal only generated names and content proofs on this pinned
//! handle. A competing SQLite writer must not block staging or cancellation.
//! Reopen runs after SQLite rollback, before any worker can start.
use super::*;
use ring::hmac;
use serde::Deserialize;
use std::{
    collections::HashSet,
    io::{Read, Seek, SeekFrom, Write},
    sync::{Arc, MutexGuard},
    time::SystemTime,
};
use uuid::Uuid;

const HEADER: &[u8] = b"cmspark-import-v1";
const TAG: usize = 32;
const SLOT: usize = 512;
const PAIR: u64 = 2 * SLOT as u64;

pub(super) struct Journal<'a> {
    pub output: Arc<Output>,
    log: &'a File,
    key: hmac::Key,
    _guard: MutexGuard<'a, ()>,
}

pub(super) struct Pending {
    pub name: String,
    pub file: stage::Staged,
}

#[derive(Serialize, Deserialize)]
struct Record {
    ticket: String,
    ext: String,
    file: Identity,
    born: Option<SystemTime>,
    size: u64,
    digest: String,
    sealed: bool,
    modified: Option<SystemTime>,
}

fn file_id(file: &File) -> Result<Identity> {
    #[cfg(unix)]
    {
        Ok(identity(&file.metadata().map_err(|_| WRITE)?))
    }
    #[cfg(windows)]
    {
        Ok(directory::stamp(file).map_err(|_| WRITE)?.id)
    }
}

fn suffix(ext: &str) -> &'static str {
    if ext == "webm" { ".webm" } else { "" }
}

// Bind every frame to this database, its lock and the pinned media directory.
// No filename, digest or bytes from an arbitrary lock can authorize deletion.
fn key(
    store: &Store,
    target: &Destination,
    output: &Output,
    stop: &AtomicBool,
) -> Result<hmac::Key> {
    let secret: Vec<u8> = save::read(&store.db, stop, || {
        store
            .db
            .query_row("SELECT secret FROM archive_recovery WHERE id=1", [], |r| {
                r.get(0)
            })
    })?;
    if secret.len() != TAG {
        return Err(CHANGED.into());
    }
    let scope = serde_json::to_vec(&(target.directory, target.database, target.lock, output.id()?))
        .map_err(|_| WRITE)?;
    let root = hmac::Key::new(hmac::HMAC_SHA256, &secret);
    Ok(hmac::Key::new(
        hmac::HMAC_SHA256,
        hmac::sign(&root, &scope).as_ref(),
    ))
}

impl<'a> Journal<'a> {
    pub(super) fn start(store: &'a Store, target: &Destination, stop: &AtomicBool) -> Result<Self> {
        let lock = store._lock.as_ref().ok_or(WRITE)?;
        let guard = lock.1.try_lock().map_err(|_| WRITE)?;
        let mut log = &lock.0;
        if log.metadata().map_err(|_| WRITE)?.len() != 0 {
            return Err(WRITE.into());
        }
        let output = Output::open(store)?;
        let key = key(store, target, &output, stop)?;
        let journal = Self {
            output,
            log,
            key,
            _guard: guard,
        };
        log.rewind()
            .and_then(|_| log.write_all(hmac::sign(&journal.key, HEADER).as_ref()))
            .and_then(|_| log.sync_data())
            .map_err(|_| WRITE)?;
        Ok(journal)
    }

    pub(super) fn stage(
        &self,
        stop: &AtomicBool,
        ext: &str,
        copy: impl FnOnce(&mut Copy<'_>) -> Result<()>,
    ) -> Result<Pending> {
        let ticket = Uuid::new_v4();
        let offset = self.log.metadata().map_err(|_| WRITE)?.len();
        let file = self.output.stage_named(stop, ticket, suffix(ext), |file| {
            let record = Record {
                ticket: ticket.to_string(),
                ext: ext.to_string(),
                file: file_id(file)?,
                born: file.metadata().map_err(|_| WRITE)?.created().ok(),
                size: 0,
                digest: hash(&[]),
                sealed: false,
                modified: None,
            };
            let mut writer = Copy {
                log: self.log,
                key: &self.key,
                offset,
                second: false,
                record,
                digest: Context::new(&SHA256),
                file,
            };
            writer.confirm()?;
            self.log.sync_data().map_err(|_| WRITE)?;
            copy(&mut writer)?;
            // Both slots hold a complete proof before publication.
            writer.checkpoint()?;
            self.log.sync_data().map_err(|_| WRITE)?;
            Ok(())
        })?;
        Ok(Pending {
            name: format!("{ticket}.{ext}"),
            file,
        })
    }

    pub(super) fn text(&self, ext: &str, text: &str, stop: &AtomicBool) -> Result<Pending> {
        self.stage(stop, ext, |writer| writer.append(text.as_bytes()))
    }
}

impl Drop for Journal<'_> {
    fn drop(&mut self) {
        // Staged guards roll back ordinary errors before the owner drops.
        let _ = self.log.set_len(0).and_then(|_| self.log.sync_data());
    }
}

// Two authenticated slots per file keep the log bounded even for a 32 GiB
// recording. Write the next prefix proof *before* its data. A process exit
// either side of write_all leaves a verifiable previous or next prefix.
pub(super) struct Copy<'a> {
    log: &'a File,
    key: &'a hmac::Key,
    offset: u64,
    second: bool,
    record: Record,
    digest: Context,
    file: &'a mut File,
}

impl Copy<'_> {
    fn confirm(&mut self) -> Result<()> {
        self.record.sealed = true;
        // Windows publishes the last-write timestamp on final handle close.
        #[cfg(unix)]
        {
            self.record.modified = Some(
                self.file
                    .metadata()
                    .and_then(|m| m.modified())
                    .map_err(|_| WRITE)?,
            );
        }
        self.checkpoint()
    }

    fn checkpoint(&mut self) -> Result<()> {
        let mut frame = [b' '; SLOT];
        serde_json::to_writer(&mut &mut frame[TAG..], &self.record).map_err(|_| WRITE)?;
        let mac = hmac::sign(self.key, &frame[TAG..]);
        frame[..TAG].copy_from_slice(mac.as_ref());
        let offset = self.offset + u64::from(self.second) * SLOT as u64;
        self.log
            .seek(SeekFrom::Start(offset))
            .and_then(|_| self.log.write_all(&frame))
            .map_err(|_| WRITE)?;
        self.second = !self.second;
        Ok(())
    }

    pub(super) fn append(&mut self, bytes: &[u8]) -> Result<()> {
        self.digest.update(bytes);
        self.record.sealed = false;
        self.record.modified = None;
        self.record.size += bytes.len() as u64;
        self.record.digest = hex::encode(self.digest.clone().finish());
        self.checkpoint()?;
        self.file.write_all(bytes).map_err(|_| WRITE)?;
        // Replace the previous prefix immediately so a later truncation
        // cannot be mistaken for an earlier interrupted write.
        self.confirm()?;
        #[cfg(test)]
        tests::recovery::interrupt("copy");
        Ok(())
    }
}

impl Record {
    fn valid(&self, mut file: &File) -> bool {
        let Ok(meta) = file.metadata() else {
            return false;
        };
        if meta.len() != self.size
            || file_id(file) != Ok(self.file)
            || self.born != meta.created().ok()
            || self
                .modified
                .is_some_and(|m| meta.modified().ok() != Some(m))
        {
            return false;
        }
        let mut left = self.size;
        let mut digest = Context::new(&SHA256);
        let mut block = vec![0; 256 * 1024];
        while left > 0 {
            let n = left.min(block.len() as u64) as usize;
            if file.read_exact(&mut block[..n]).is_err() {
                return false;
            }
            digest.update(&block[..n]);
            left -= n as u64;
        }
        hex::encode(digest.finish()) == self.digest
    }

    fn reclaim(&self, saved: &HashSet<String>, output: &Output) {
        if !Uuid::parse_str(&self.ticket).is_ok_and(|id| id.to_string() == self.ticket)
            || !matches!(self.ext.as_str(), "wav" | "webm" | "mp4" | "txt" | "md")
        {
            return;
        }
        let part = format!(".{}.part{}", self.ticket, suffix(&self.ext));
        let name = format!("{}.{}", self.ticket, self.ext);
        let undo = format!(".{}.undo", self.ticket);
        let paths = [&undo, &part, &name];
        if !paths.iter().any(|path| saved.contains(*path)) {
            for candidate in paths {
                output.reclaim(candidate, &undo, |file| self.valid(file));
            }
        }
    }
}

// Only the durable schema belongs in the startup transaction. Recover
// files only after it commits and while the directory lock is still held.
pub(in crate::store) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS archive_recovery(
          id INTEGER PRIMARY KEY CHECK(id=1), secret BLOB NOT NULL CHECK(length(secret)=32));
         INSERT OR IGNORE INTO archive_recovery VALUES(1,randomblob(32));",
    )
    .map_err(|_| WRITE.to_owned())
}

pub(in crate::store) fn recover(store: &Store) -> Result<()> {
    let mut log = &store._lock.as_ref().ok_or(WRITE)?.0;
    let len = log.metadata().map_err(|_| WRITE)?.len();
    if !(TAG as u64..=TAG as u64 + 100_000 * PAIR).contains(&len) {
        return Ok(());
    }
    let Ok(target) = Destination::current(store) else {
        return Ok(());
    };
    let Ok(output) = Output::private(target.path.join("Meetings")) else {
        return Ok(());
    };
    let key = key(store, &target, &output, &AtomicBool::default())?;
    let mut header = [0; TAG];
    log.rewind()
        .and_then(|_| log.read_exact(&mut header))
        .map_err(|_| WRITE)?;
    if hmac::verify(&key, HEADER, &header).is_err() {
        return Ok(());
    }
    let tx =
        rusqlite::Transaction::new_unchecked(&store.db, rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| WRITE)?;
    // A large import must not rescan the entire job history for each file.
    let saved = tx
        .prepare("SELECT lower(file) FROM native_jobs WHERE file<>''")
        .and_then(|mut stmt| {
            stmt.query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<HashSet<String>>>()
        })
        .map_err(|_| WRITE)?;
    for _ in 0..(len - TAG as u64).div_ceil(PAIR) {
        let mut records = Vec::new();
        for _ in 0..2 {
            let mut frame = [0; SLOT];
            if let Err(e) = log.read_exact(&mut frame) {
                if e.kind() == std::io::ErrorKind::UnexpectedEof {
                    break;
                }
                return Err(WRITE.into());
            }
            if hmac::verify(&key, &frame[TAG..], &frame[..TAG]).is_ok()
                && let Ok(record) = serde_json::from_slice::<Record>(&frame[TAG..])
            {
                records.push(record);
            }
        }
        // The other slot can only be a prediction of the *next* block, or
        // an older prediction for an already confirmed block.
        records.sort_by_key(|r| (r.size, r.sealed));
        for record in records.iter().rev() {
            record.reclaim(&saved, &output);
            if record.sealed {
                break;
            }
        }
    }
    tx.commit().map_err(|_| WRITE)?;
    log.set_len(0)
        .and_then(|_| log.sync_data())
        .map_err(|_| WRITE.into())
}
