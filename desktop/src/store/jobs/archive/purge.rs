//! Destructive cleanup is a desktop-only operation on archived jobs. The
//! pending journal contains no external path or source content. If a crash
//! occurs, retain the archived rows and require a new user confirmation.
use super::*;
use crate::library::directory::{self, Root};
use crate::store::migrate::save::transaction;
use ring::digest::{SHA256, digest};
use std::{collections::BTreeSet, fs::File, io::ErrorKind};
#[cfg(test)]
mod tests;

#[cfg(unix)]
#[path = "purge/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "purge/windows.rs"]
mod platform;

const INTERRUPTED: &str =
    "清理尚未完成，部分文件可能已移除。请保留本机会议目录，检查权限后从已归档列表继续清理。";
const UNSAFE: &str =
    "无法核对本机会议副本，未继续清理。请检查文件是否已移动、更改或被其他程序占用。";

#[derive(PartialEq, Eq)]
struct Stamp {
    stable: String,
    change: (i64, i64),
    size: u64,
}
struct Entry {
    job: Job,
    ticket: Uuid,
    signature: String,
    observed: Option<(Stamp, bool)>,
}
impl Entry {
    fn pending(&self) -> String {
        format!("{}.pending-purge", self.ticket)
    }
    fn signature(&self, stamp: &Stamp) -> String {
        let data = format!(
            "{}:{}:{}:{}",
            self.ticket, self.job.id, self.job.file, stamp.stable
        );
        hex::encode(digest(&SHA256, data.as_bytes()))
    }
    fn inspect(&self, path: &Path, root: &Root, started: bool) -> Result<Option<(Stamp, bool)>> {
        let original = self.job.path(path)?;
        let id = original
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or(UNSAFE)?;
        if id.get_version_num() != 4 || id.get_variant() != uuid::Variant::RFC4122 {
            return Err(UNSAFE.into());
        }
        let exists = |path: &Path| match path.symlink_metadata() {
            Ok(m) if m.is_file() => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            _ => Err(UNSAFE),
        };
        let pending = path.join(self.pending());
        let (file, staged) = match (exists(&original)?, exists(&pending)?) {
            (true, false) => (original, false),
            (false, true) if cfg!(unix) && started => (pending, true),
            (false, false) if started => return Ok(None),
            _ => return Err(UNSAFE.into()),
        };
        let opened = directory::selected(&file, true).map_err(|_| UNSAFE)?;
        let stamp = platform::stamp(&opened, root)?;
        if started && self.signature(&stamp) != self.signature {
            return Err(UNSAFE.into());
        }
        Ok(Some((stamp, staged)))
    }
}

pub(crate) struct Purge {
    id: u64,
    path: PathBuf,
    root: Root,
    items: Vec<Entry>,
    retry: bool,
}
impl Purge {
    pub(crate) fn detail(&self) -> String {
        let files: Vec<_> = self
            .items
            .iter()
            .filter_map(|item| item.observed.as_ref())
            .collect();
        let bytes = files.iter().map(|(s, _)| u128::from(s.size)).sum::<u128>();
        let media = self.items.iter().filter(|i| i.job.kind.media()).count();
        let continuing = if self.retry {
            "上次清理中断，部分文件可能已经移除。"
        } else {
            ""
        };
        format!(
            "{continuing}将永久清理本机会议 #{} 及其关联记录，共 {} 项，含 {} 个录制记录。待删除 {} 个文件（{} 字节）。\n此操作无法撤销。旧版原目录、外部导出的副本和知识库内容保持不变。",
            self.id,
            self.items.len(),
            media,
            files.len(),
            bytes
        )
    }
    fn verify(&self, db: &Store, started: bool) -> Result<()> {
        if db.meeting_dir()? != self.path {
            return Err(CHANGED.into());
        }
        platform::current(&self.root, &self.path)?;
        let jobs = db.meeting_family(self.id, false)?;
        if self.items.len() != jobs.len() {
            return Err(CHANGED.into());
        }
        for (item, mut job) in self.items.iter().zip(jobs) {
            if started {
                if !job.purging() || ticket(db, job.id)? != (item.ticket, item.signature.clone()) {
                    return Err(CHANGED.into());
                }
                job.state.clone_from(&item.job.state);
            }
            if job != item.job {
                return Err(CHANGED.into());
            }
            let unique: bool = db
                .db
                .query_row(
                    "SELECT count(*)=1 FROM native_jobs WHERE file=? COLLATE NOCASE",
                    [&job.file],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if !unique {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }
    fn unchanged(&self, stop: &AtomicBool) -> Result<()> {
        if !self.root.unchanged(&self.path) {
            return Err(UNSAFE.into());
        }
        for item in &self.items {
            if stop.load(Ordering::Acquire) {
                return Err(CANCEL.into());
            }
            if item.inspect(&self.path, &self.root, self.retry)? != item.observed {
                return Err(UNSAFE.into());
            }
        }
        Ok(())
    }
}

fn ticket(db: &Store, id: u64) -> Result<(Uuid, String)> {
    let (value, signature): (String, String) = db
        .db
        .query_row(
            "SELECT ticket,signature FROM native_purge WHERE job=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|_| UNSAFE)?;
    let ticket = Uuid::parse_str(&value).map_err(|_| UNSAFE)?;
    if ticket.to_string() != value
        || ticket.get_version_num() != 4
        || signature.len() != 64
        || !signature.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(UNSAFE.into());
    }
    Ok((ticket, signature))
}

impl Store {
    pub(crate) fn plan_purge(&self, id: u64, stop: &AtomicBool) -> Result<Purge> {
        let jobs = self.meeting_family(id, false)?;
        let retry = jobs
            .iter()
            .find(|job| job.id == id)
            .ok_or(CHANGED)?
            .purging();
        if jobs.len() > LIMIT
            || jobs
                .iter()
                .any(|j| !j.archived() || !j.kind.meeting() || j.purging() != retry)
        {
            return Err(CHANGED.into());
        }
        let path = self.meeting_dir()?;
        let root = Root::open_store(&path).map_err(|_| UNSAFE)?;
        let mut items = vec![];
        for job in jobs {
            if stop.load(Ordering::Acquire) {
                return Err(CANCEL.into());
            }
            let (ticket, signature) = if retry {
                ticket(self, job.id)?
            } else {
                (Uuid::new_v4(), String::new())
            };
            let mut entry = Entry {
                job,
                ticket,
                signature,
                observed: None,
            };
            entry.observed = entry.inspect(&path, &root, retry)?;
            if !retry {
                entry.signature = entry.signature(&entry.observed.as_ref().ok_or(UNSAFE)?.0);
            }
            items.push(entry);
        }
        let plan = Purge {
            id,
            path,
            root,
            items,
            retry,
        };
        plan.verify(self, retry)?;
        Ok(plan)
    }

    fn journal_purge(&self, plan: &Purge, stop: &AtomicBool) -> Result<()> {
        plan.unchanged(stop)?;
        transaction(
            &self.db,
            stop,
            CANCEL,
            WRITE,
            |tx| {
                plan.verify(self, plan.retry)?;
                if !plan.retry {
                    tx.execute_batch(
                        "CREATE TABLE IF NOT EXISTS native_purge(
                    job INTEGER PRIMARY KEY REFERENCES native_jobs(id) ON DELETE CASCADE,
                    ticket TEXT NOT NULL UNIQUE,signature TEXT NOT NULL)",
                    )
                    .map_err(db_error)?;
                    for item in &plan.items {
                        if tx.execute("UPDATE native_jobs SET state='purging' WHERE id=? AND state='archived' AND file=?",params![item.job.id,item.job.file]).map_err(db_error)?!=1{return Err(CHANGED.into());}
                        tx.execute(
                            "INSERT INTO native_purge(job,ticket,signature) VALUES(?,?,?)",
                            params![item.job.id, item.ticket.to_string(), item.signature],
                        )
                        .map_err(db_error)?;
                    }
                }
                // Test FK constraints and any dependent tables before touching
                // a single file. The actual removal follows the durable journal.
                tx.execute_batch("SAVEPOINT check_cleanup")
                    .map_err(db_error)?;
                self.drop_purged(plan)?;
                tx.execute_batch("ROLLBACK TO check_cleanup; RELEASE check_cleanup")
                    .map_err(db_error)?;
                Ok(())
            },
            |_| plan.unchanged(stop),
        )
    }

    fn drop_purged(&self, plan: &Purge) -> Result<()> {
        plan.verify(self, true)?;
        let has_assets:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='archive_assets')",[],|r|r.get(0)).map_err(db_error)?;
        let has_receipt:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('archive_assets') WHERE name='receipt')",[],|r|r.get(0)).map_err(db_error)?;
        let mut receipts = BTreeSet::<String>::new();
        for item in &plan.items {
            if has_assets {
                let sql = if has_receipt {
                    "SELECT origin FROM archive_assets WHERE job=?1 UNION SELECT receipt FROM archive_assets WHERE job=?1 AND receipt IS NOT NULL"
                } else {
                    "SELECT origin FROM archive_assets WHERE job=?1"
                };
                let mut stmt = self.db.prepare_cached(sql).map_err(db_error)?;
                let keys = stmt
                    .query_map([item.job.id], |r| r.get::<_, String>(0))
                    .map_err(db_error)?;
                for key in keys {
                    receipts.insert(key.map_err(db_error)?);
                }
            }
            // Failed descendants have no saved payload. Keep their task
            // history, detaching only the obsolete parent reference.
            self.db.execute("UPDATE native_jobs SET parent=NULL WHERE parent=? AND state IN ('stopped','error','interrupted')",[item.job.id]).map_err(db_error)?;
            if self
                .db
                .execute(
                    "DELETE FROM native_jobs WHERE id=? AND file=? AND state='purging'",
                    params![item.job.id, item.job.file],
                )
                .map_err(db_error)?
                != 1
            {
                return Err(CHANGED.into());
            }
        }
        for key in receipts {
            if self
                .db
                .execute(
                    "DELETE FROM archive_imports WHERE origin=? AND thread IS NULL",
                    [key],
                )
                .map_err(db_error)?
                != 1
            {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }

    pub(crate) fn purge_meeting(&self, plan: &Purge, stop: &AtomicBool) -> Result<usize> {
        self.journal_purge(plan, stop)?;
        // After the commit, finish the confirmed operation even when the
        // window is closing. A failure remains visible; never auto-retry it.
        self.complete_purge(plan)
            .map_err(|_| INTERRUPTED.to_string())
    }
    fn complete_purge(&self, plan: &Purge) -> Result<usize> {
        for item in &plan.items {
            platform::current(&plan.root, &plan.path)?;
            if let Some((expected, staged)) = &item.observed {
                platform::remove(plan, item, expected, *staged)?;
            }
        }
        let finished = || {
            platform::current(&plan.root, &plan.path)?;
            for item in &plan.items {
                if item.inspect(&plan.path, &plan.root, true)?.is_some() {
                    return Err(CHANGED.into());
                }
            }
            Ok(())
        };
        finished()?;
        #[cfg(unix)]
        plan.root.directory.sync_all().map_err(|_| WRITE)?;
        transaction(
            &self.db,
            &AtomicBool::default(),
            CANCEL,
            WRITE,
            |_| self.drop_purged(plan),
            |_| finished(),
        )?;
        Ok(plan.items.len())
    }
}
