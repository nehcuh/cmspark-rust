//! A panel transcript is a standalone archive unless explicitly associated
//! with a separately approved recording from the same panel.
pub(crate) mod media;
pub(crate) mod revision;
pub(crate) mod shared;
use super::*;
#[cfg(not(target_os = "macos"))]
use crate::library::directory::{self, Root};
#[cfg(windows)]
use crate::store::migrate::{create_private, discard_private, verify_private};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(target_os = "macos")]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs::File,
    io::Write,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
};

const FAILED: &str = "无法保存扩展会议原稿";
const MAX_TEXT: u64 = 1024 * 1024;

pub(crate) struct Archive {
    linked: AtomicI64,
    path: PathBuf,
    identity: (u64, u64),
    #[cfg(windows)]
    keeper: File,
    #[cfg(not(target_os = "macos"))]
    root: Root,
    published: AtomicBool,
}
pub(crate) struct Writer {
    file: File,
    archive: Arc<Archive>,
    size: u64,
}

impl Writer {
    pub(crate) fn new(dir: &Path) -> Result<Self> {
        Self::open(dir, "txt")
    }

    pub(crate) fn stage(dir: &Path, kind: Kind, contents: &str) -> Result<Arc<Archive>> {
        let ext = match kind {
            Kind::Transcribe => "txt",
            Kind::Minutes | Kind::Translation => "md",
            _ => return Err(FAILED.into()),
        };
        Self::open(dir, ext)?.append(contents)
    }

    fn open(dir: &Path, ext: &str) -> Result<Self> {
        Self::create(dir, Uuid::new_v4(), ext)
    }

    fn create(dir: &Path, id: Uuid, ext: &str) -> Result<Self> {
        let name = format!("{id}.{ext}");
        let path = dir.join(&name);
        #[cfg(not(target_os = "macos"))]
        let root = Root::open(dir).map_err(|_| FAILED)?;
        #[cfg(unix)]
        let (file, identity) = {
            #[cfg(target_os = "macos")]
            let meta = dir.symlink_metadata().map_err(|_| FAILED)?;
            #[cfg(target_os = "linux")]
            let meta = root.directory.metadata().map_err(|_| FAILED)?;
            if !dir.is_absolute()
                || !meta.is_dir()
                || meta.uid() != unsafe { libc::geteuid() }
                || meta.mode() & 0o077 != 0
            {
                return Err(FAILED.into());
            }
            #[cfg(target_os = "macos")]
            let file = File::options()
                .read(matches!(ext, "webm" | "wav"))
                .write(ext == "wav")
                .append(ext != "wav")
                .create_new(true)
                .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
                .mode(0o600)
                .open(&path)
                .map_err(|_| FAILED)?;
            #[cfg(target_os = "linux")]
            let file = {
                use std::{
                    ffi::CString,
                    os::fd::{AsRawFd, FromRawFd},
                };
                let name = CString::new(name).map_err(|_| FAILED)?;
                let flags = libc::O_CREAT
                    | libc::O_EXCL
                    | libc::O_CLOEXEC
                    | libc::O_NONBLOCK
                    | libc::O_NOFOLLOW
                    | match ext {
                        "wav" => libc::O_RDWR,
                        "webm" => libc::O_RDWR | libc::O_APPEND,
                        _ => libc::O_WRONLY | libc::O_APPEND,
                    };
                // SAFETY: the directory is pinned and the UUID is one fresh
                // component. Acquire ownership only of a successful descriptor.
                unsafe {
                    let fd = libc::openat(
                        root.directory.as_raw_fd(),
                        name.as_ptr(),
                        flags,
                        0o600 as libc::c_int,
                    );
                    if fd < 0 {
                        return Err(FAILED.into());
                    }
                    File::from_raw_fd(fd)
                }
            };
            let meta = file.metadata().map_err(|_| FAILED)?;
            (file, (meta.dev(), meta.ino()))
        };
        #[cfg(windows)]
        let (file, identity, keeper) = {
            verify_private(&root.directory)?;
            if directory::path(&root.directory).map_err(|_| FAILED)? != dir {
                return Err(FAILED.into());
            }
            let file = create_private(&path)?;
            let inspect = || {
                verify_private(&file).ok()?;
                let stamp = directory::stamp(&file).ok()?;
                if stamp.size != 0 || stamp.id.0 != root.id().0 {
                    return None;
                }
                Some((stamp.id, file.try_clone().ok()?))
            };
            let Some((id, keeper)) = inspect() else {
                discard_private(&file);
                return Err(FAILED.into());
            };
            (file, id, keeper)
        };
        let archive = Arc::new(Archive {
            linked: AtomicI64::new(0),
            path,
            identity,
            #[cfg(windows)]
            keeper,
            #[cfg(not(target_os = "macos"))]
            root,
            published: AtomicBool::new(false),
        });
        if archive.size() != Some(0) {
            return Err(FAILED.into());
        }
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
    // A derived document is a new job. Publish only after the UI has
    // revalidated this connection and its model grant, never on the worker.
    pub(crate) fn publish(
        &self,
        db: &Store,
        kind: Kind,
        source: Option<&Archive>,
        label: &str,
    ) -> Result<()> {
        self.publish_record(db, kind, source, label, None, None)
    }
    pub(crate) fn publish_with_taints(
        &self,
        db: &Store,
        kind: Kind,
        source: Option<&Archive>,
        label: &str,
        taints: &crate::store::taints::TaintSet,
    ) -> Result<()> {
        self.publish_record(db, kind, source, label, None, Some(taints))
    }
    fn publish_record(
        &self,
        db: &Store,
        kind: Kind,
        source: Option<&Archive>,
        label: &str,
        revision: Option<&crate::store::review_labels::ReviewLabels>,
        taints: Option<&crate::store::taints::TaintSet>,
    ) -> Result<()> {
        if self.published.load(Ordering::Acquire)
            || self.path.parent() != Some(&db.meeting_dir()?)
            || !self.size().is_some_and(|n| n > 0 && n <= MAX_TEXT)
            || !kind.extension_allowed(self.path.extension().and_then(|s| s.to_str()).unwrap_or(""))
            || !matches!(kind, Kind::Transcribe | Kind::Minutes | Kind::Translation)
        {
            return Err(FAILED.into());
        }
        let name = |a: &Archive| {
            a.path
                .file_name()
                .and_then(|s| s.to_str())
                .map(String::from)
                .ok_or(FAILED)
        };
        let tx = db.db.unchecked_transaction().map_err(db_error)?;
        let (parent, previous) = if let Some(original) = source {
            if !original.published.load(Ordering::Acquire)
                || original.path.parent() != self.path.parent()
                || original.size().is_none_or(|n| n == 0 || n > MAX_TEXT)
            {
                return Err(FAILED.into());
            }
            let (id,media,partial):(u64,Option<u64>,bool)=tx.query_row(
                "SELECT id,parent,archive_only FROM native_jobs WHERE kind='Transcribe' AND file=? AND state='done'",
                [name(original)?],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))
            ).map_err(db_error)?;
            if revision.is_some() {
                if partial {
                    return Err(FAILED.into());
                }
                (media, Some(id))
            } else {
                (Some(id), None)
            }
        } else {
            if kind != Kind::Transcribe {
                return Err(FAILED.into());
            }
            (None, None)
        };
        let id: i64 = tx
            .query_row(
                "INSERT INTO native_jobs(kind,parent,started,state,file,detail,archive_only)
                 VALUES(?,?,?,'done',?,?,?) RETURNING id",
                params![
                    format!("{kind:?}"),
                    parent,
                    Local::now().timestamp(),
                    name(self)?,
                    label,
                    kind == Kind::Transcribe && revision.is_none()
                ],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if let Some(t) = taints {
            crate::store::taints::write_job_taints(&tx, id as u64, t)?;
        }
        if let Some(labels) = revision {
            crate::store::review_labels::ReviewLabels::prepare(&tx)?;
            labels.save(&tx, id, previous)?;
        }
        tx.commit().map_err(db_error)?;
        self.published.store(true, Ordering::Release);
        Ok(())
    }

    #[cfg(unix)]
    fn size(&self) -> Option<u64> {
        #[cfg(target_os = "macos")]
        let meta = self.path.symlink_metadata().ok()?;
        #[cfg(target_os = "linux")]
        let meta = {
            let parent = self.root.directory.metadata().ok()?;
            if parent.mode() & 0o077 != 0
                || parent.uid() != unsafe { libc::geteuid() }
                || !self.root.same_directory(self.path.parent()?)
            {
                return None;
            }
            directory::selected(&self.path, true)
                .ok()?
                .metadata()
                .ok()?
        };
        (meta.is_file()
            && meta.nlink() == 1
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0
            && (meta.dev(), meta.ino()) == self.identity)
            .then_some(meta.len())
    }

    #[cfg(windows)]
    fn size(&self) -> Option<u64> {
        verify_private(&self.root.directory).ok()?;
        verify_private(&self.keeper).ok()?;
        let stamp = directory::stamp(&self.keeper).ok()?;
        (stamp.id == self.identity
            && self.root.same_directory(self.path.parent()?)
            && directory::path(&self.keeper).ok()? == self.path)
            .then_some(stamp.size)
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
                 VALUES ('Transcribe',NULL,?,'done',?,'Chrome 扩展 · 已保存转写片段',1)",
                    params![Local::now().timestamp(), name],
                )
                .map_err(db_error)?;
            self.published.store(true, Ordering::Release);
        }
        let linked = self.linked.load(Ordering::Acquire);
        if complete && store.db.execute(
            "UPDATE native_jobs SET archive_only=0,detail='Chrome 扩展 · 原稿已保存'
             WHERE kind='Transcribe' AND parent IS ? AND state='done' AND file=? AND archive_only=1",
            params![(linked>0).then_some(linked),name]).map_err(db_error)?!=1 {
            return Err(FAILED.into())
        }
        Ok(())
    }
}
impl Drop for Archive {
    fn drop(&mut self) {
        if self.published.load(Ordering::Acquire) {
            return;
        }
        #[cfg(windows)]
        discard_private(&self.keeper);
        #[cfg(unix)]
        if self.size().is_some() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[test]
fn a_second_output_keeps_the_first_writable_and_dropped_drafts_disappear() {
    let tmp = crate::store::private_test_dir();
    let db = Store::open(tmp.path()).unwrap();
    let dir = db.meeting_dir().unwrap();
    {
        let mut transcript = Writer::new(&dir).unwrap();
        let first = transcript.append("alpha").unwrap();
        let second = Writer::new(&dir).unwrap().append("beta").unwrap();
        assert_ne!(first.path, second.path);
        transcript.append("gamma").unwrap();
        assert_eq!(std::fs::read_to_string(&first.path).unwrap(), "alphagamma");
        assert_eq!(std::fs::read_to_string(&second.path).unwrap(), "beta");
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
}
