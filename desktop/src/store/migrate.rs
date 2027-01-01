//! Explicit Companion archive import. The preview retains counts and a seal,
//! never the original chat rows, credentials or the user's file selections in SQLite.
use super::{Connection, OpenFlags, Result, Store, params};
#[cfg(windows)]
use crate::library::directory;
use crate::library::directory::Root;
use ring::digest::{Context, SHA256, digest};
use serde::Serialize;
use stage::Output;
#[cfg(all(windows, feature = "native-runtime"))]
pub(crate) use stage::create_and_pin_private_directory;
#[cfg(windows)]
pub(super) use stage::discard_private;
#[cfg(all(windows, feature = "standalone"))]
pub(crate) use stage::private_directory;
pub(crate) use stage::publish_private;
#[cfg(windows)]
pub(crate) use stage::{create_private, create_private_directory, playback_cache};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::{
    collections::HashMap,
    fs::{self, File},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
#[cfg(windows)]
pub(crate) use windows::permissions::private as verify_private;

mod archive;
mod dialog;
pub(super) use dialog::protect_legacy_imports;
mod groups;
mod index;
mod ownership;
pub(crate) mod report;
use report::{Backup, Kind, Mark, Scope};
pub(super) mod recovery;
pub(super) mod save;
mod source;
#[cfg(unix)]
pub(super) mod stage;
#[cfg(windows)]
#[path = "migrate/stage_windows.rs"]
pub(super) mod stage;
#[cfg(test)]
mod tests;
pub(crate) mod weight;
#[cfg(windows)]
mod windows;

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
    pub(crate) rows: Vec<report::Row>,
    notices: report::Notices,
    pub threads: usize,
    pub repaired_threads: usize,
    pub indexed_threads: usize,
    pub limited_threads: usize,
    pub missing_files: usize,
    pub projects: usize,
    pub memberships: usize,
    pub messages: usize,
    pub meetings: usize,
    pub transcripts: usize,
    pub originals: usize,
    pub minutes: usize,
    pub visual_frames: usize,
    pub damaged_visuals: usize,
    pub recoverable_frames: usize,
    pub recoverable_meetings: usize,
    pub recordings: usize,
    pub media_bytes: u64,
    pub masked: usize,
    pub skipped: usize,
    pub duplicates: usize,
    pub conflicts: usize,
    pub connection: Option<(String, String)>,
    pub preferences: super::host_config::restore::Preferences,
}

pub struct Preview {
    pub counts: Counts,
    pub include_preferences: bool,
    pub include_mini: bool,
    pub include_recovered: bool,
    pub(crate) source: Backup,
    pub(crate) only: Option<Scope>,
    root: Root,
    seal: String,
    destination: Box<Destination>,
}

#[derive(Serialize)]
struct Turn {
    user: String,
    answer: String,
    state: &'static str,
    // Preserve the original projection for verifying pre-upgrade receipts.
    #[serde(skip)]
    stamp: dialog::Stamp,
}

#[derive(Serialize)]
struct Dialog {
    title: String,
    updated: i64,
    archived: bool,
    turns: Vec<Turn>,
    #[serde(skip)]
    access: dialog::Access,
    #[serde(skip)]
    previous: Option<String>,
    #[serde(skip)]
    index: index::Projection,
}

#[derive(Serialize)]
struct Meeting {
    title: String,
    started: i64,
    thread: Option<String>,
    // Preserve the historical meeting projection. The source dialog must
    // be independently verified on this same scan before it can be opened.
    #[serde(skip)]
    owner: Option<ownership::Incarnation>,
    recordings: Vec<Recording>,
    transcript: Option<String>,
    labels: Vec<(String, bool)>,
    minutes: Option<String>,
    stale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    original: Option<Original>,
    // Nonempty only when adding a missing original to an unchanged,
    // previously imported meeting. No stored job is replaced.
    #[serde(skip)]
    supplement: Option<(String, String, bool)>,
}

#[derive(Serialize)]
struct Original {
    text: String,
    labels: Vec<(String, bool)>,
}

#[derive(Serialize)]
struct Visual {
    title: String,
    started: i64,
    attachment: String,
    // Exact receipt of the source meeting, including its recording list.
    family: Option<(String, String)>,
    #[serde(skip)]
    recovered: bool,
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
    staged: Option<recovery::Pending>,
}

struct Item<T> {
    key: String,
    revision: String,
    data: T,
}

#[derive(Default)]
struct Batch {
    dialogs: Vec<Item<Dialog>>,
    // Projection only, never serialized into the historical chat digest.
    incarnations: HashMap<String, ownership::Incarnation>,
    groups: groups::Groups,
    meetings: Vec<Item<Meeting>>,
    visuals: Vec<Item<Visual>>,
    counts: Counts,
    seal: String,
}

type Identity = (u64, u64);
#[cfg(unix)]
fn identity(metadata: &fs::Metadata) -> Identity {
    (metadata.dev(), metadata.ino())
}

#[derive(PartialEq, Eq)]
struct Destination {
    path: PathBuf,
    directory: Identity,
    database: Identity,
    lock: Identity,
}

#[cfg(unix)]
impl Destination {
    fn current(store: &Store) -> Result<Self> {
        use rusqlite::ffi;
        let database = Path::new(store.db.path().ok_or(WRITE)?);
        let path = database
            .parent()
            .ok_or(WRITE)?
            .canonicalize()
            .map_err(|_| WRITE)?;
        let directory = path.symlink_metadata().map_err(|_| WRITE)?;
        let file = database.symlink_metadata().map_err(|_| WRITE)?;
        let lock = path
            .join("native.lock")
            .symlink_metadata()
            .map_err(|_| WRITE)?;
        let opened = store
            ._lock
            .as_ref()
            .ok_or(WRITE)?
            .metadata()
            .map_err(|_| WRITE)?;
        // Store::open has already tightened these exact objects. Do not
        // import private content if permissions changed after the preview.
        let private =
            |m: &fs::Metadata| m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0;
        if !private(&directory)
            || !private(&file)
            || !private(&lock)
            || !directory.is_dir()
            || !file.is_file()
            || !lock.is_file()
            || file.nlink() != 1
            || lock.nlink() != 1
            || database.parent() != Some(&path)
            || identity(&lock) != identity(&opened)
        {
            return Err(CHANGED.into());
        }
        let mut moved: libc::c_int = 0;
        // SAFETY: our live bundled SQLite connection is borrowed exclusively
        // by this thread. Its Unix VFS writes a single int for HAS_MOVED.
        let rc = unsafe {
            ffi::sqlite3_file_control(
                store.db.handle(),
                c"main".as_ptr(),
                ffi::SQLITE_FCNTL_HAS_MOVED,
                (&mut moved as *mut libc::c_int).cast(),
            )
        };
        if rc != ffi::SQLITE_OK || moved != 0 {
            return Err(CHANGED.into());
        }
        Ok(Self {
            path,
            directory: identity(&directory),
            database: identity(&file),
            lock: identity(&lock),
        })
    }

    fn separate(&self, path: &Path, root: &Root) -> Result<()> {
        let selected = path.canonicalize().map_err(|_| INVALID)?;
        let source = identity(&root.directory.metadata().map_err(|_| INVALID)?);
        let contains = |path: &Path, id: Identity| -> Result<bool> {
            for ancestor in path.ancestors() {
                if identity(&ancestor.symlink_metadata().map_err(|_| INVALID)?) == id {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        // File IDs catch case/normalization aliases on macOS volumes.
        if selected.starts_with(&self.path)
            || self.path.starts_with(&selected)
            || contains(&selected, self.directory)?
            || contains(&self.path, source)?
        {
            return Err("请选择与本机数据目录分开的旧版目录".into());
        }
        Ok(())
    }
}

pub struct Target {
    // Retain a copy of the exclusive process lock throughout the worker.
    worker: Store,
    #[cfg(windows)]
    _pinned: Root,
    destination: Destination,
    media: bool,
}

impl Store {
    // Avoid Store::init here: opening a worker must never run crash recovery.
    pub(crate) fn meeting_worker(&self) -> Result<Store> {
        Ok(self.migration_target(false)?.worker)
    }

    pub fn migration_target(&self, media: bool) -> Result<Target> {
        if self.busy() {
            return Err("请先等待当前对话完成".into());
        }
        let destination = Destination::current(self)?;
        #[cfg(windows)]
        let pinned = Root::open(&destination.path).map_err(|_| CHANGED)?;
        #[cfg(windows)]
        if pinned.id() != destination.directory {
            return Err(CHANGED.into());
        }
        let lock = self._lock.as_ref().ok_or(WRITE)?.clone();
        let db = Connection::open_with_flags(
            self.db.path().ok_or(WRITE)?,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|_| WRITE)?;
        let worker = Store {
            history_prefix: Default::default(),
            #[cfg(feature = "native-runtime")]
            selected_public_id: None,
            #[cfg(feature = "native-runtime")]
            pending_terminal_repairs: std::cell::RefCell::new(std::collections::VecDeque::new()),
            #[cfg(feature = "native-runtime")]
            retired_repair_tickets: std::cell::RefCell::new(Vec::new()),
            #[cfg(all(test, feature = "native-runtime"))]
            before_finish_inner_hook: std::cell::RefCell::new(None),
            #[cfg(all(test, feature = "native-runtime"))]
            before_restrictive_tx_hook: std::cell::RefCell::new(None),
            #[cfg(all(test, feature = "native-runtime"))]
            after_config_commit_hook: std::cell::RefCell::new(None),
            #[cfg(feature = "native-runtime")]
            dispatched_side_effect_ops: std::cell::RefCell::new(std::collections::HashMap::new()),
            #[cfg(feature = "native-runtime")]
            uncertain_lines_in_memory: std::cell::RefCell::new(std::collections::HashSet::new()),
            nonblocking_depth: std::cell::Cell::new(0),
            #[cfg(feature = "native-runtime")]
            draft_pack: None,
            #[cfg(feature = "native-runtime")]
            draft_project: None,
            #[cfg(feature = "native-runtime")]
            diagnostic_key: Box::new(ring::hmac::Key::new(
                ring::hmac::HMAC_SHA256,
                uuid::Uuid::new_v4().as_bytes(),
            )),
            revocation_quarantine: std::cell::RefCell::new(std::collections::HashSet::new()),
            scoped_revocation_quarantines: std::cell::RefCell::new(Vec::new()),
            pending_unresolved_clears: std::cell::RefCell::new(Vec::new()),
            in_memory_grant_seq: std::cell::Cell::new(Self::current_grant_seq_in(&db)?),
            next_quarantine_id: std::cell::Cell::new(0),
            revocation_epoch: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            #[cfg(feature = "native-runtime")]
            stop_quarantined_threads: std::cell::RefCell::new(std::collections::HashSet::new()),
            #[cfg(feature = "native-runtime")]
            pending_quarantine_rechecks: std::cell::RefCell::new(std::collections::HashSet::new()),
            #[cfg(feature = "native-runtime")]
            preflight_cancelled_threads: std::cell::RefCell::new(std::collections::HashSet::new()),
            #[cfg(feature = "native-runtime")]
            preflight_spawned_threads: std::cell::RefCell::new(std::collections::HashSet::new()),
            #[cfg(feature = "native-runtime")]
            in_preflight: std::cell::Cell::new(false),
            #[cfg(feature = "native-runtime")]
            preflight_quarantined: std::cell::Cell::new(false),
            #[cfg(feature = "native-runtime")]
            pending_verified_settlements: std::cell::RefCell::new(std::collections::BTreeMap::new()),
            #[cfg(feature = "native-runtime")]
            deferred_not_dispatched_committed: std::cell::RefCell::new(Vec::new()),
            #[cfg(feature = "native-runtime")]
            pending_unsent_outbound_cleanups: std::cell::RefCell::new(
                std::collections::BTreeSet::new(),
            ),
            #[cfg(feature = "native-runtime")]
            op_extra_taints: std::cell::RefCell::new(std::collections::HashMap::new()),
            #[cfg(feature = "native-runtime")]
            pending_diagnostics: std::cell::RefCell::new(std::collections::VecDeque::new()),
            db,
            _lock: Some(lock),
            seq: 0,
            runs: vec![],
            #[cfg(feature = "native-runtime")]
            recent_lines: std::collections::VecDeque::new(),
            selected: 0,
            lines: Vec::new(),
        };
        if Destination::current(&worker)? != destination {
            return Err(CHANGED.into());
        }
        worker
            .db
            .execute_batch(
                "PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON; PRAGMA trusted_schema=OFF;",
            )
            .map_err(|_| WRITE)?;
        Ok(Target {
            worker,
            #[cfg(windows)]
            _pinned: pinned,
            destination,
            media,
        })
    }
}

impl Target {
    fn verify(&self, path: &Path, root: &Root) -> Result<()> {
        if !root.unchanged(path) || self.destination != Destination::current(&self.worker)? {
            return Err(CHANGED.into());
        }
        self.destination.separate(path, root)
    }

    pub fn preview(self, path: PathBuf, stop: &AtomicBool) -> Result<Preview> {
        self.review(path, None, stop)
    }

    pub(crate) fn retry(self, backup: Backup, item: Scope, stop: &AtomicBool) -> Result<Preview> {
        self.review(backup.path, Some((backup.identity, item)), stop)
    }

    fn review(
        self,
        path: PathBuf,
        retry: Option<(Identity, Scope)>,
        stop: &AtomicBool,
    ) -> Result<Preview> {
        check(stop)?;
        let root = Root::open(&path).map_err(|_| INVALID)?;
        self.verify(&path, &root)?;
        #[cfg(windows)]
        let dir = root.id();
        #[cfg(unix)]
        let dir = identity(&root.directory.metadata().map_err(|_| INVALID)?);
        if retry.as_ref().is_some_and(|(old, _)| *old != dir) {
            return Err(CHANGED.into());
        }
        let only = retry.map(|(_, item)| item);
        let batch = source::load(&root, &self.worker.db, None, stop, only.as_ref())?;
        self.verify(&path, &root)?;
        Ok(Preview {
            counts: batch.counts,
            include_preferences: false,
            include_mini: false,
            include_recovered: false,
            source: Backup {
                path,
                identity: dir,
            },
            only,
            root,
            seal: batch.seal,
            destination: Box::new(self.destination),
        })
    }

    pub fn import(self, plan: Preview, model: bool, stop: &AtomicBool) -> Result<Counts> {
        check(stop)?;
        if self.destination != *plan.destination {
            return Err(CHANGED.into());
        }
        let path = &plan.source.path;
        self.verify(path, &plan.root)?;
        // Do not create a media directory before verifying both roots.
        let output = if self.media && (plan.counts.meetings > 0 || plan.include_recovered) {
            Some(recovery::Journal::start(
                &self.worker,
                &self.destination,
                stop,
            )?)
        } else {
            None
        };
        let root = Root::open(path).map_err(|_| CHANGED)?;
        self.verify(path, &plan.root)?;
        let mut batch = source::load(
            &root,
            &self.worker.db,
            output.as_ref(),
            stop,
            plan.only.as_ref(),
        )?;
        if !root.unchanged(path) || plan.seal != batch.seal || plan.counts != batch.counts {
            return Err(CHANGED.into());
        }
        batch
            .counts
            .preferences
            .select(plan.include_preferences, plan.include_mini);
        if plan.include_recovered {
            batch.counts.visual_frames += batch.counts.recoverable_frames;
            batch.counts.meetings += batch.counts.recoverable_meetings;
        } else {
            batch.visuals.retain(|v| !v.data.recovered);
            batch.counts.recoverable_frames = 0;
            batch.counts.recoverable_meetings = 0;
        }
        if !model {
            batch.counts.connection = None;
        }
        let mut counts = save::commit(&self.worker.db, batch, output.as_ref(), stop, || {
            self.verify(path, &plan.root)
        })?;
        counts.finish_rows(plan.include_recovered);
        Ok(counts)
    }
}

impl Store {
    pub(crate) fn visual_text(&self, id: u64, stop: &AtomicBool) -> Result<String> {
        use std::io::Read;
        check(stop)?;
        let job = self.job(id)?;
        if job.kind != super::jobs::Kind::Visual || !job.saved() || job.archive_only() {
            return Err(INVALID.into());
        }
        let path = job.existing(&self.meeting_dir()?)?;
        let mut file = crate::library::directory::selected(&path, true).map_err(|_| CHANGED)?;
        let before = file.metadata().map_err(|_| CHANGED)?;
        if !(1..=2 * 1024 * 1024).contains(&before.len()) {
            return Err(CHANGED.into());
        }
        let mut text = String::new();
        Read::by_ref(&mut file)
            .take(before.len() + 1)
            .read_to_string(&mut text)
            .map_err(|_| CHANGED)?;
        let after = crate::library::directory::selected(&path, true).map_err(|_| CHANGED)?;
        #[cfg(unix)]
        let same = identity(&before) == identity(&after.metadata().map_err(|_| CHANGED)?);
        #[cfg(windows)]
        let same = directory::stamp(&file).map_err(|_| CHANGED)?
            == directory::stamp(&after).map_err(|_| CHANGED)?;
        check(stop)?;
        if !same
            || before.len() != text.len() as u64
            || !self.visual_verified(id, &text)
            || !self.job(id)?.saved()
        {
            return Err("画面文字已变化，请保留原版资料并重新核对。".into());
        }
        Ok(text)
    }
    pub(crate) fn visual_verified(&self, id: u64, text: &str) -> bool {
        self.db
            .query_row(
                "SELECT digest FROM archive_visual_text WHERE job=?",
                [id],
                |r| r.get::<_, String>(0),
            )
            .is_ok_and(|expected| expected == hash(text.as_bytes()))
    }
}
