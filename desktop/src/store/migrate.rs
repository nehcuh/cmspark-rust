//! Explicit Companion archive import. The preview retains counts and a seal,
//! never the original chat rows, credentials or the user's file selections in SQLite.
use super::{Connection, OpenFlags, Result, Store, params};
use crate::library::directory::Root;
use ring::digest::{Context, SHA256, digest};
use serde::Serialize;
use std::{
    collections::HashMap,
    fs::{self, File},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::NamedTempFile;

mod archive;
pub(super) mod save;
mod source;
#[cfg(test)]
mod tests;

const INVALID: &str = "无法核验旧版档案，请检查目录、文件格式和访问权限";
const CHANGED: &str = "预检后资料或本机记录已变化，请退出旧版并重新选择目录";
const LIMIT: &str = "档案超过单次导入上限，请选择较小的旧版备份";
const WRITE: &str = "未能写入本机数据，已取消导入。请检查目录权限和剩余空间";
const CANCEL: &str = "已取消导入";

fn check(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        Err(CANCEL.into())
    } else {
        Ok(())
    }
}

fn hash(bytes: &[u8]) -> String {
    hex::encode(digest(&SHA256, bytes))
}

fn key(ty: &str, id: &str) -> String {
    hash(format!("{ty}:{id}").as_bytes())
}

#[derive(Default, PartialEq, Eq)]
pub struct Counts {
    pub threads: usize,
    pub messages: usize,
    pub meetings: usize,
    pub transcripts: usize,
    pub minutes: usize,
    pub recordings: usize,
    pub media_bytes: u64,
    pub masked: usize,
    pub skipped: usize,
    pub duplicates: usize,
    pub conflicts: usize,
    pub connection: Option<(String, String)>,
}

pub struct Preview {
    pub counts: Counts,
    path: PathBuf,
    root: Root,
    seal: String,
}

#[derive(Serialize)]
struct Turn {
    user: String,
    answer: String,
    state: &'static str,
}

#[derive(Serialize)]
struct Dialog {
    title: String,
    updated: i64,
    archived: bool,
    turns: Vec<Turn>,
}

#[derive(Serialize)]
struct Meeting {
    title: String,
    started: i64,
    thread: Option<String>,
    recordings: Vec<Recording>,
    transcript: Option<String>,
    labels: Vec<(String, bool)>,
    minutes: Option<String>,
    stale: bool,
}

#[derive(Serialize)]
struct Recording {
    name: String,
    ext: String,
    size: usize,
    modified: (i64, i64),
    partial: bool,
    // Staged only on the confirmation pass. No file path enters the journal.
    #[serde(skip)]
    staged: Option<NamedTempFile>,
}

struct Item<T> {
    key: String,
    revision: String,
    data: T,
}

#[derive(Default)]
struct Batch {
    dialogs: Vec<Item<Dialog>>,
    meetings: Vec<Item<Meeting>>,
    counts: Counts,
    seal: String,
}

pub struct Target {
    // Preserve the workspace's single-process lock across the background job.
    _lock: File,
    db: Connection,
    output: Option<PathBuf>,
}

impl Store {
    // Reuse the exact database and lock checks for independent archive work.
    // Avoid Store::init here: opening a worker must never run crash recovery.
    pub(super) fn meeting_worker(&self) -> Result<Store> {
        let target = self.migration_target(false)?;
        Ok(Store {
            db: target.db,
            _lock: Some(target._lock),
            seq: 0,
            run: None,
            selected: 0,
            lines: Vec::new(),
        })
    }

    pub fn migration_target(&self, media: bool) -> Result<Target> {
        if self.busy() {
            return Err("请先等待当前对话完成".into());
        }
        let lock = self
            ._lock
            .as_ref()
            .ok_or(WRITE)?
            .try_clone()
            .map_err(|_| WRITE)?;
        let path = Path::new(self.db.path().ok_or(WRITE)?);
        let id = || {
            let meta = path.symlink_metadata().map_err(|_| WRITE)?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(WRITE);
            }
            Ok((meta.dev(), meta.ino()))
        };
        let before = id()?;
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|_| WRITE)?;
        if before != id()? {
            return Err(CHANGED.into());
        }
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON; PRAGMA trusted_schema=OFF;",
        )
        .map_err(|_| WRITE)?;
        let output = if media {
            Some(self.meeting_dir()?)
        } else {
            None
        };
        Ok(Target {
            _lock: lock,
            db,
            output,
        })
    }
}

impl Target {
    pub fn preview(self, path: PathBuf, stop: &AtomicBool) -> Result<Preview> {
        check(stop)?;
        let root = Root::open(&path).map_err(|_| INVALID)?;
        let destination = Path::new(self.db.path().ok_or(WRITE)?)
            .parent()
            .ok_or(WRITE)?;
        let selected = path.canonicalize().map_err(|_| INVALID)?;
        if selected.starts_with(destination) || destination.starts_with(&selected) {
            return Err("请选择与本机数据目录分开的旧版目录".into());
        }
        let batch = source::load(&root, &self, stop)?;
        if !root.unchanged(&path) {
            return Err(CHANGED.into());
        }
        Ok(Preview {
            counts: batch.counts,
            path,
            root,
            seal: batch.seal,
        })
    }

    pub fn import(mut self, plan: Preview, model: bool, stop: &AtomicBool) -> Result<Counts> {
        check(stop)?;
        if !plan.root.unchanged(&plan.path) {
            return Err(CHANGED.into());
        }
        let root = Root::open(&plan.path).map_err(|_| CHANGED)?;
        let mut batch = source::load(&root, &self, stop)?;
        if !root.unchanged(&plan.path) || plan.seal != batch.seal || plan.counts != batch.counts {
            return Err(CHANGED.into());
        }
        if !model {
            batch.counts.connection = None;
        }
        save::commit(&mut self, batch, stop)
    }
}
