//! A panel meeting has no retained recording. Journal it like a migrated
//! standalone transcript, with review disabled until the entire input drains.
use super::*;
use std::{
    fs::File,
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const FAILED: &str = "无法保存扩展会议原稿";
const MAX_TEXT: u64 = 1024 * 1024;

pub(crate) struct Archive {
    path: PathBuf,
    identity: (u64, u64),
    published: AtomicBool,
}
pub(crate) struct Writer {
    file: File,
    archive: Arc<Archive>,
    size: u64,
}

impl Writer {
    pub(crate) fn new(dir: &Path) -> Result<Self> {
        let meta = dir.symlink_metadata().map_err(|_| FAILED)?;
        if !dir.is_absolute()
            || !meta.is_dir()
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o077 != 0
        {
            return Err(FAILED.into());
        }
        let path = dir.join(format!("{}.txt", Uuid::new_v4()));
        let file = File::options()
            .append(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
            .mode(0o600)
            .open(&path)
            .map_err(|_| FAILED)?;
        let meta = file.metadata().map_err(|_| FAILED)?;
        let archive = Arc::new(Archive {
            path,
            identity: (meta.dev(), meta.ino()),
            published: AtomicBool::new(false),
        });
        Ok(Self {
            archive,
            file,
            size: 0,
        })
    }

    pub(crate) fn append(&mut self, text: &str) -> Result<Arc<Archive>> {
        let size = self.size.saturating_add(text.len() as u64);
        if text.trim().is_empty() || size > MAX_TEXT || self.archive.size() != Some(self.size) {
            return Err(FAILED.into());
        }
        self.file
            .write_all(text.as_bytes())
            .and_then(|_| self.file.sync_all())
            .map_err(|_| FAILED)?;
        if self.archive.size() != Some(size) {
            return Err(FAILED.into());
        }
        self.size = size;
        Ok(self.archive.clone())
    }
}

impl Archive {
    fn size(&self) -> Option<u64> {
        let meta = self.path.symlink_metadata().ok()?;
        (meta.is_file()
            && meta.nlink() == 1
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0
            && (meta.dev(), meta.ino()) == self.identity)
            .then_some(meta.len())
    }

    // Only the host event loop commits. A cancelled or disconnected peer
    // cannot promote a late worker message to a new desktop job.
    pub(crate) fn commit(&self, store: &Store, complete: bool) -> Result<()> {
        if self.path.parent() != Some(&store.meeting_dir()?)
            || !self.size().is_some_and(|n| n > 0 && n <= MAX_TEXT)
        {
            return Err(FAILED.into());
        }
        let name = self
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(FAILED)?;
        if !self.published.load(Ordering::Acquire) {
            store
                .db
                .execute(
                    "INSERT INTO native_jobs(kind,parent,started,state,file,detail,archive_only)
                 VALUES ('Transcribe',NULL,?,'done',?,'Chrome 扩展 · 已保存转写片段，无录音',1)",
                    params![Local::now().timestamp(), name],
                )
                .map_err(db_error)?;
            self.published.store(true, Ordering::Release);
        }
        if complete && store.db.execute(
            "UPDATE native_jobs SET archive_only=0,detail='Chrome 扩展 · 原稿已保存，无录音'
             WHERE kind='Transcribe' AND parent IS NULL AND state='done' AND file=? AND archive_only=1",
            [name]).map_err(db_error)?!=1 {
            return Err(FAILED.into())
        }
        Ok(())
    }
}
impl Drop for Archive {
    fn drop(&mut self) {
        if !self.published.load(Ordering::Acquire) && self.size().is_some() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
