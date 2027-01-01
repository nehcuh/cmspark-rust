//! The standalone database only imports reviewed archives. Saved credentials live in a separate encrypted vault.
use chrono::Local;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
type Result<T> = std::result::Result<T, String>;

#[cfg(feature = "native-runtime")]
mod acp;
#[cfg(feature = "native-runtime")]
pub(crate) mod acp_drafts;
#[cfg(feature = "native-runtime")]
pub(crate) mod acp_history;
#[cfg(feature = "native-runtime")]
mod acp_trust;
#[cfg(feature = "native-runtime")]
pub(crate) mod delivery;
#[cfg(feature = "native-runtime")]
pub(crate) mod diagnostics;
#[cfg(feature = "native-runtime")]
pub(crate) mod fleet;
#[cfg(feature = "native-runtime")]
pub(crate) mod host_activity;
#[cfg(feature = "native-runtime")]
pub(crate) mod host_config;
#[cfg(feature = "native-runtime")]
pub(crate) mod host_resources;
#[cfg(feature = "native-runtime")]
pub(crate) mod host_search;
pub(crate) mod host_threads;
#[cfg(feature = "native-runtime")]
pub mod jobs;
#[cfg(feature = "native-runtime")]
pub mod migrate;
#[cfg(feature = "native-runtime")]
mod observations;
#[cfg(feature = "native-runtime")]
pub(crate) mod packs;
#[cfg(feature = "native-runtime")]
pub mod plans;
#[cfg(feature = "native-runtime")]
mod projects;
#[cfg(feature = "native-runtime")]
pub(crate) mod quick_draft;
#[cfg(feature = "native-runtime")]
pub(crate) mod recall;
#[cfg(feature = "native-runtime")]
mod review_labels;
#[cfg(feature = "native-runtime")]
pub(crate) mod schedules;
#[cfg(feature = "native-runtime")]
pub mod speakers;
pub(crate) mod taints;
#[cfg(feature = "native-runtime")]
pub(crate) mod task_loop;
// Same predicate and source bytes as the selected Anneal unit in verification/.
#[path = "../../lease/src/revision.rs"]
pub(crate) mod revision;

#[derive(Debug)]
pub struct Thread {
    // A private connection name is local decoration, never a public title.
    #[cfg(feature = "native-runtime")]
    pub(crate) acp_name: Option<String>,
    pub id: i64,
    pub public_id: String,
    pub title: String,
    pub date: String,
    pub project_id: Option<String>,
    pub project: Option<String>,
    pub folder: Option<String>,
    pub tags: Vec<String>,
    pub pinned: bool,
    pub interrupted: bool,
    pub hit: Option<HistoryHit>,
}

/// Only keep a short excerpt in the sidebar, never a second transcript.
#[derive(Debug)]
pub struct HistoryHit {
    pub line: i64,
    pub excerpt: String,
    pub highlight: std::ops::Range<usize>,
}

impl HistoryHit {
    /// Preserve the exact occurrence through truncation and whitespace changes.
    /// Searching the shortened text again would select an earlier duplicate.
    pub(crate) fn new(line: i64, body: &str, start: usize, len: usize) -> Self {
        let left = body[..start]
            .char_indices()
            .rev()
            .nth(4)
            .map_or(0, |(i, _)| i);
        let right = body[start..]
            .char_indices()
            .nth(40)
            .map_or(body.len(), |(i, _)| start + i);
        let single_line = |ch: char| if ch.is_whitespace() { ' ' } else { ch };
        let mut excerpt = String::new();
        if left > 0 {
            excerpt.push('…');
        }
        excerpt.extend(body[left..start].chars().map(single_line));
        let begin = excerpt.len();
        let end = (start + len).min(right);
        excerpt.extend(body[start..end].chars().map(single_line));
        let highlight = begin..excerpt.len();
        excerpt.extend(body[end..right].chars().map(single_line));
        if right < body.len() {
            excerpt.push('…');
        }
        Self {
            line,
            excerpt,
            highlight,
        }
    }
}

/// Only the stable wire ID is searchable. A short word such as "a" should
/// not match every sixteenth thread unless the user enters "#a".
#[derive(Default)]
pub(crate) struct ThreadLookup<'a> {
    id: Option<&'a str>,
    prefix: bool,
}

impl<'a> ThreadLookup<'a> {
    /// A lone marker means the user has just started typing an ID. Keep the
    /// same list (and archive scope) visible until a search term follows.
    pub(crate) fn list_query(raw: &'a str) -> &'a str {
        match raw.trim() {
            "#" => "",
            query => query,
        }
    }

    fn new(query: &'a str) -> Self {
        let id = query.strip_prefix('#').unwrap_or(query);
        Self {
            id: valid_thread_id(id).then_some(id),
            prefix: query.starts_with('#') || id.len() >= 4,
        }
    }

    // Used in both lists before sorting and paging. Bind the user's
    // literal ID and prefix flag at ?3 and ?4 respectively.
    const SQL: &str = "CASE WHEN ?3 IS NULL THEN 0
        WHEN public_id=?3 THEN 3
        WHEN public_id=?3 COLLATE NOCASE THEN 2
        WHEN ?4 AND instr(lower(public_id),lower(?3))=1 THEN 1
        ELSE 0 END";

    #[cfg(feature = "native-runtime")]
    fn rank(&self, id: &str) -> u8 {
        match self.id {
            Some(q) if id == q => 3,
            Some(q) if id.eq_ignore_ascii_case(q) => 2,
            Some(q)
                if self.prefix && id.get(..q.len()).is_some_and(|s| s.eq_ignore_ascii_case(q)) =>
            {
                1
            }
            _ => 0,
        }
    }
}

pub(crate) fn valid_thread_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

#[derive(Debug)]
pub struct Line {
    #[cfg_attr(not(feature = "native-runtime"), allow(dead_code))]
    pub id: i64,
    pub user: bool,
    pub desktop_web: bool,
    /// Restore the destination when editing a failed turn. Never grants access.
    #[cfg_attr(not(feature = "native-runtime"), allow(dead_code))]
    pub task_window: bool,
    pub desktop_app: bool,
    /// Prior route only. Never an authorization or proof of successful retrieval.
    pub public_query: bool,
    pub body: String,
    pub state: String,
    pub(crate) taints: taints::TaintSet,
}

impl Line {
    fn check_replay(&self) -> Result<()> {
        if self.desktop_app {
            return Err("请重新选择应用，核对任务后再发送。".into());
        }
        if self.desktop_web {
            return Err("请重新编辑网页任务，核对后再发送。".into());
        }
        Ok(())
    }
}

const UNSAVED_STOP: &str = "已中止，停止状态未能保存";

pub struct Request {
    pub ticket: u64,
    pub cancel: Arc<AtomicBool>,
    pub messages: Vec<Value>,
    pub(crate) taints: taints::TaintSet,
    /// Set ONLY after `desktop_input::review_text` verifies a fresh per-send
    /// cryptographic approval stamp for the exact target receiver.
    pub(crate) local_disclosure_approved: bool,
}

#[derive(Default)]
struct Submission<'a> {
    #[cfg(feature = "native-runtime")]
    consume_mini_draft: bool,
    desktop_web: bool,
    task_window: bool,
    desktop_app: bool,
    public_research: bool,
    private_material: bool,
    extra_taint: taints::TaintSet,
    client: Option<&'a str>,
    attachment: Option<&'a str>,
    #[cfg(feature = "native-runtime")]
    project: Option<(&'a str, i64)>,
}

#[cfg(feature = "native-runtime")]
impl Submission<'_> {
    // The origin belongs to the pending reply, regardless of which editor
    // owns the request. It must survive cancellation before the first call.
    fn desktop(delivery: crate::Delivery) -> Self {
        let mut submission = Self::default();
        match delivery {
            crate::Delivery::Text | crate::Delivery::Automatic | crate::Delivery::PublicBrowse => {}
            crate::Delivery::Chrome => submission.desktop_web = true,
            #[cfg(target_os = "macos")]
            crate::Delivery::App => submission.desktop_app = true,
        }
        submission
    }
}

impl Request {
    // Keep the existing template prefix stable and the time reference
    // constant for the entire turn, including subsequent tool calls.
    pub(crate) fn with_local_date(mut self, now: chrono::DateTime<chrono::FixedOffset>) -> Self {
        use chrono::Datelike;
        let weekday = ["一", "二", "三", "四", "五", "六", "日"]
            [now.weekday().num_days_from_monday() as usize];
        let reference = format!(
            "设备本地日期 {}（星期{weekday}，UTC{}）。以此理解本轮的今天、昨天等相对日期。\
             本地日期和对话历史不能证明实时情况。涉及最新信息时，核对来源的发布日期、数据对应时间和时区。\
             没有可核实的最新来源时，请明确说明，勿编造数据或声称已联网查询。",
            now.date_naive(),
            now.format("%:z")
        );
        if let Some(Value::String(prefix)) = self
            .messages
            .first_mut()
            .filter(|m| m["role"] == "system")
            .and_then(|m| m.get_mut("content"))
        {
            prefix.push_str("\n\n");
            prefix.push_str(&reference);
        } else {
            self.messages
                .insert(0, json!({"role":"system", "content":reference}));
        }
        self
    }

    #[cfg(feature = "native-runtime")]
    // References are per request. Never persist the expanded text in the dialogue.
    pub(crate) fn with_reference(mut self, text: Option<&str>) -> Self {
        if let Some(background) = text.filter(|v| !v.is_empty())
            && let Some(last) = self.messages.last_mut()
        {
            self.taints.insert(taints::TaintClass::PrivateLocal);
            last["content"] = json!(format!(
                "{}\n\n本轮用户请求\n{}",
                background,
                last["content"].as_str().unwrap_or_default()
            ));
        }
        self
    }
}

#[cfg(feature = "native-runtime")]
fn local_receipt(body: &str, names: &[String], digest: &str) -> Result<String> {
    if body.len() > 128 * 1024
        || !(1..=10).contains(&names.len())
        || names.iter().any(|name| {
            name.trim().is_empty() || name.len() > 512 || name.chars().any(char::is_control)
        })
        || digest.len() != 64
        || !digest
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err("消息过长或附件信息无效，请重新选择。".into());
    }
    // Distinguish one-shot local uploads from panel and archive receipts.
    // All receipts still prevent regeneration without the original files.
    Ok(format!("quick:{digest}"))
}

struct Run {
    ticket: u64,
    #[cfg(feature = "native-runtime")]
    desktop_surface: Option<diagnostics::EntrySurface>,
    cancel: Arc<AtomicBool>,
    row: i64,
    thread: i64,
    #[cfg(feature = "native-runtime")]
    public_id: Option<String>,
    body: String,
    #[cfg(feature = "native-runtime")]
    checkpointed_bytes: usize,
}

// A terminal fork in another thread may inherit an open file description
// until exec. Release the lock explicitly only after the last real database
// owner (including a migration or recording worker) has closed SQLite.
struct DirectoryLock(
    File,
    // Workers share the same locked file description. Only one archive
    // transfer may use its recovery log at a time.
    #[cfg(feature = "native-runtime")] std::sync::Mutex<()>,
);
impl std::ops::Deref for DirectoryLock {
    type Target = File;
    fn deref(&self) -> &File {
        &self.0
    }
}
impl Drop for DirectoryLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Queued terminal repair for a turn cancelled during transient `SQLITE_BUSY`/`SQLITE_LOCKED`
/// contention (`R10-P1-05`): lets GPUI cancel & retire the run immediately in `< 2 ms`, then
/// commits the authoritative final line state (`"已停止生成"` vs `OUTCOME_UNKNOWN_STOP`) and
/// clears temporary quarantine once SQLite unlocks!
#[cfg(feature = "native-runtime")]
#[derive(Clone, Debug)]
pub(crate) struct PendingTerminalRepair {
    pub(crate) ticket: u64,
    pub(crate) thread: i64,
    pub(crate) line: i64,
    pub(crate) body: String,
    pub(crate) state: String,
    pub(crate) public_id: Option<String>,
    pub(crate) coordinator_task_id: Option<String>,
    /// Exact loop generation armed on this thread when Stop ran (`R11-P1-06`).
    /// Prevents a delayed repair from cancelling a successor task's loop permit/progress!
    pub(crate) expected_loop_gen: Option<u64>,
}

/// Authoritative terminal disposition committed by `Store::finish_inner` (`R16-P1-03`):
/// guarantees SQLite, Coordinator, Wire, and usage tracking always consume the EXACT
/// state committed to disk instead of re-sampling cancellation at two separate points.
#[cfg(feature = "native-runtime")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FinishOutcome {
    /// Committed `state == ""` (normal success), carrying the exact committed reply body
    /// so post-commit wire/coordinator delivery NEVER depends on a second SQLite read (`R17-P1-03`).
    CommittedOk(String),
    CommittedStopped,
    CommittedOutcomeUnknown,
    CommittedError(String),
    NotActive,
}

#[cfg(feature = "native-runtime")]
impl FinishOutcome {
    pub(crate) fn committed(&self) -> bool {
        !matches!(self, Self::NotActive)
    }
}

// Retain just one bounded prefix and its IDs for the active search. Re-run
// the original SQL for every edit, including excerpts, order and visibility.
struct HistoryPrefix {
    query: String,
    archived: bool,
    version: (u64, i64),
    ids: String,
}

pub struct Store {
    db: Connection,
    history_prefix: std::cell::RefCell<Option<HistoryPrefix>>,
    _lock: Option<Arc<DirectoryLock>>,
    seq: u64,
    runs: Vec<Run>,
    #[cfg(feature = "native-runtime")]
    recent_lines: std::collections::VecDeque<(u64, i64)>,
    pub selected: i64,
    #[cfg(feature = "native-runtime")]
    selected_public_id: Option<String>,
    #[cfg(feature = "native-runtime")]
    pending_terminal_repairs: std::cell::RefCell<std::collections::VecDeque<PendingTerminalRepair>>,
    /// Tickets whose `PendingTerminalRepair` was retired by conversation deletion (`R16-P2-01`)
    /// so `Host::op_ledger` can reclaim their retained `InFlight` entries cleanly.
    #[cfg(feature = "native-runtime")]
    retired_repair_tickets: std::cell::RefCell<Vec<u64>>,
    #[cfg(all(test, feature = "native-runtime"))]
    before_finish_inner_hook: std::cell::RefCell<Option<Box<dyn FnMut() + Send>>>,
    #[cfg(all(test, feature = "native-runtime"))]
    pub(crate) before_restrictive_tx_hook: std::cell::RefCell<Option<Box<dyn FnMut() + Send>>>,
    #[cfg(all(test, feature = "native-runtime"))]
    pub(crate) after_config_commit_hook: std::cell::RefCell<Option<Box<dyn FnMut() + Send>>>,
    /// Pure in-memory mirror of dispatched side-effect op IDs per line (`R11-P1-01`), so even
    /// under `BEGIN EXCLUSIVE` / `BEGIN IMMEDIATE` a contended Stop immediately knows a Chrome
    /// write was dispatched and emits `outcome_unknown: true` on wire + coordinator!
    #[cfg(feature = "native-runtime")]
    dispatched_side_effect_ops:
        std::cell::RefCell<std::collections::HashMap<i64, std::collections::HashSet<i64>>>,
    #[cfg(feature = "native-runtime")]
    uncertain_lines_in_memory: std::cell::RefCell<std::collections::HashSet<i64>>,
    /// Reentrant nesting counter for nonblocking `busy_timeout = 0` scopes (`R11-P1-07`) so
    /// an inner `with_nonblocking_busy_timeout_ref` NEVER prematurely restores 5s mid-outer-scope!
    nonblocking_depth: std::cell::Cell<u32>,
    #[cfg(feature = "native-runtime")]
    draft_pack: Option<Box<Value>>,
    #[cfg(feature = "native-runtime")]
    pub(crate) draft_project: Option<(String, String)>,
    #[cfg(feature = "native-runtime")]
    diagnostic_key: Box<ring::hmac::Key>,
    revocation_quarantine:
        std::cell::RefCell<std::collections::HashSet<(String, taints::DataCategory)>>,
    scoped_revocation_quarantines: std::cell::RefCell<Vec<taints::ScopedQuarantine>>,
    pending_unresolved_clears: std::cell::RefCell<Vec<taints::PendingUnresolvedClear>>,
    in_memory_grant_seq: std::cell::Cell<u64>,
    next_quarantine_id: std::cell::Cell<u64>,
    revocation_epoch: Arc<std::sync::atomic::AtomicU64>,
    #[cfg(feature = "native-runtime")]
    stop_quarantined_threads: std::cell::RefCell<std::collections::HashSet<i64>>,
    #[cfg(feature = "native-runtime")]
    pending_quarantine_rechecks: std::cell::RefCell<std::collections::HashSet<i64>>,
    #[cfg(feature = "native-runtime")]
    preflight_cancelled_threads: std::cell::RefCell<std::collections::HashSet<i64>>,
    #[cfg(feature = "native-runtime")]
    preflight_spawned_threads: std::cell::RefCell<std::collections::HashSet<i64>>,
    #[cfg(feature = "native-runtime")]
    in_preflight: std::cell::Cell<bool>,
    #[cfg(feature = "native-runtime")]
    preflight_quarantined: std::cell::Cell<bool>,
    #[cfg(feature = "native-runtime")]
    pending_verified_settlements:
        std::cell::RefCell<std::collections::BTreeMap<i64, (String, diagnostics::Outcome)>>,
    #[cfg(feature = "native-runtime")]
    deferred_not_dispatched_committed: std::cell::RefCell<Vec<i64>>,
    #[cfg(feature = "native-runtime")]
    pending_unsent_outbound_cleanups: std::cell::RefCell<std::collections::BTreeSet<String>>,
    #[cfg(feature = "native-runtime")]
    op_extra_taints: std::cell::RefCell<std::collections::HashMap<i64, taints::TaintSet>>,
    #[cfg(feature = "native-runtime")]
    pending_diagnostics:
        std::cell::RefCell<std::collections::VecDeque<(Option<i64>, diagnostics::DiagnosticEvent)>>,
    pub lines: Vec<Line>,
}

/// RAII SQLite `SAVEPOINT` wrapper that acts as an atomic transaction at top level
/// and nests cleanly inside an outer `SAVEPOINT preflight_batch` during whole-batch
/// preflight simulation (`R22-P1-01`..`09`, `R23-P0-01`).
#[cfg(feature = "native-runtime")]
pub(crate) struct Savepoint<'a> {
    db: &'a Connection,
    name: &'static str,
    committed: bool,
    must_nest: bool,
}

#[cfg(feature = "native-runtime")]
impl<'a> Savepoint<'a> {
    pub(crate) fn new(db: &'a Connection, name: &'static str, must_nest: bool) -> Result<Self> {
        if must_nest && db.is_autocommit() {
            return Err("预检事务状态已丢失，已阻止继续模拟。".into());
        }
        db.execute_batch(&format!("SAVEPOINT {name};"))
            .map_err(db_error)?;
        Ok(Self {
            db,
            name,
            committed: false,
            must_nest,
        })
    }

    pub(crate) fn commit(mut self) -> Result<()> {
        if self.must_nest && self.db.is_autocommit() {
            return Err("预检事务状态已丢失，拒绝提交。".into());
        }
        self.db
            .execute_batch(&format!("RELEASE SAVEPOINT {};", self.name))
            .map_err(db_error)?;
        self.committed = true;
        Ok(())
    }
}

#[cfg(feature = "native-runtime")]
impl std::ops::Deref for Savepoint<'_> {
    type Target = Connection;
    fn deref(&self) -> &Self::Target {
        self.db
    }
}

#[cfg(feature = "native-runtime")]
impl Drop for Savepoint<'_> {
    fn drop(&mut self) {
        if !self.committed && !self.db.is_autocommit() {
            let _ = self.db.execute_batch(&format!(
                "ROLLBACK TO SAVEPOINT {0}; RELEASE SAVEPOINT {0};",
                self.name
            ));
        }
    }
}

/// Scoped transactional guard for whole-batch preflight: wraps ALL local SQLite
/// tool simulations in `SAVEPOINT preflight_batch` plus transient worker-liveness
/// overlays, detects outer transaction loss (`RAISE(ROLLBACK)` / I/O fault), and
/// explicitly verifies full rollback + autocommit restoration before replying (`R23-P0-01`).
#[cfg(feature = "native-runtime")]
pub(crate) struct PreflightGuard<'a> {
    store: &'a Store,
    rolled_back: bool,
}

#[cfg(feature = "native-runtime")]
impl PreflightGuard<'_> {
    pub(crate) fn transaction_active(&self) -> bool {
        !self.store.db.is_autocommit()
    }

    pub(crate) fn rollback_and_verify(mut self) -> Result<()> {
        self.rolled_back = true;
        self.store.in_preflight.set(false);
        self.store.preflight_cancelled_threads.borrow_mut().clear();
        self.store.preflight_spawned_threads.borrow_mut().clear();
        if self.store.db.is_autocommit() {
            // Outer `preflight_batch` savepoint was collapsed by a transaction-aborting
            // SQLite error (`RAISE(ROLLBACK)` / fault). Fail closed!
            return Err("预检外层事务已被中止，已阻止本批次执行。".into());
        }
        let res = self.store.db.execute_batch(
            "ROLLBACK TO SAVEPOINT preflight_batch; RELEASE SAVEPOINT preflight_batch;",
        );
        if let Err(e) = res {
            let _ = self.store.db.execute_batch("ROLLBACK;");
            self.store.preflight_quarantined.set(true);
            return Err(format!("预检事务回滚失败，已隔离连接 ({e})"));
        }
        if !self.store.db.is_autocommit() {
            let _ = self.store.db.execute_batch("ROLLBACK;");
            self.store.preflight_quarantined.set(true);
            return Err("预检事务未能恢复 autocommit 状态，已隔离连接。".into());
        }
        Ok(())
    }
}

#[cfg(feature = "native-runtime")]
impl Drop for PreflightGuard<'_> {
    fn drop(&mut self) {
        if !self.rolled_back {
            self.store.in_preflight.set(false);
            self.store.preflight_cancelled_threads.borrow_mut().clear();
            self.store.preflight_spawned_threads.borrow_mut().clear();
            if !self.store.db.is_autocommit()
                && self
                    .store
                    .db
                    .execute_batch(
                        "ROLLBACK TO SAVEPOINT preflight_batch; RELEASE SAVEPOINT preflight_batch;",
                    )
                    .is_err()
            {
                let _ = self.store.db.execute_batch("ROLLBACK;");
                self.store.preflight_quarantined.set(true);
            }
            if !self.store.db.is_autocommit() {
                self.store.preflight_quarantined.set(true);
            }
        }
    }
}

fn db_error(e: rusqlite::Error) -> String {
    format!("无法读写本地会话 ({e})")
}

#[cfg(feature = "native-runtime")]
fn is_sqlite_busy_err(e: &rusqlite::Error) -> bool {
    matches!(
        e,
        rusqlite::Error::SqliteFailure(err, _)
            if matches!(
                err.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            )
    )
}

#[cfg(feature = "native-runtime")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NonblockingFinishError {
    Busy(String),
    Fatal(String),
}

fn changed_thread(result: rusqlite::Result<usize>) -> Result<()> {
    if result.map_err(db_error)? == 1 {
        Ok(())
    } else {
        Err("未找到所选对话，请刷新后重试".into())
    }
}

#[cfg(unix)]
fn protect_storage(file: &File, directory: bool) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let meta = file.metadata().map_err(|e| e.to_string())?;
    // Only the dedicated app directory and its own regular, single-link files
    // can be tightened. Never chmod a symlink target or another user's files.
    if meta.uid() != unsafe { libc::geteuid() }
        || (directory && !meta.is_dir())
        || (!directory && (!meta.is_file() || meta.nlink() != 1))
        || meta.mode() & 0o022 != 0
    {
        return Err("本机数据目录或文件的所有者、权限或链接不安全，请检查后重试。".into());
    }
    if meta.mode() & 0o077 != 0 {
        file.set_permissions(fs::Permissions::from_mode(if directory {
            0o700
        } else {
            0o600
        }))
        .map_err(|_| "无法将本机数据设为仅自己可读写".to_owned())?;
    }
    Ok(())
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let mut dir = fs::DirBuilder::new();
        #[cfg(unix)]
        dir.mode(0o700);
        dir.recursive(true)
            .create(path)
            .map_err(|e| e.to_string())?;
        if path.is_symlink() {
            return Err("本地数据目录不能是符号链接".into());
        }
        #[cfg(unix)]
        {
            let handle = File::options()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(path)
                .map_err(|e| e.to_string())?;
            protect_storage(&handle, true)?;
        }
        // Resolve system directory aliases (e.g. /var on macOS) before applying
        // SQLite's NOFOLLOW check. Never resolve either file through a link.
        let path = path.canonicalize().map_err(|e| e.to_string())?;
        let lock_path = path.join("native.lock");
        let db_path = path.join("conversations.sqlite3");
        if lock_path.is_symlink() || db_path.is_symlink() {
            return Err("本地数据文件不能是符号链接".into());
        }
        let mut options = File::options();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        let lock = options.open(lock_path).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        protect_storage(&lock, false)?;
        lock.try_lock()
            .map_err(|_| "已有原生窗口正在使用这个数据目录".to_string())?;
        // Create with 0600 before SQLite opens the file. A previous installation
        // may have used SQLite's 0644 default under a private parent directory.
        #[cfg(unix)]
        protect_storage(&options.open(&db_path).map_err(|e| e.to_string())?, false)?;
        let db = Connection::open_with_flags(
            db_path,
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(db_error)?;
        let lock = DirectoryLock(
            lock,
            #[cfg(feature = "native-runtime")]
            std::sync::Mutex::new(()),
        );
        let store = Self::init(db, Some(Arc::new(lock)))?;
        #[cfg(feature = "native-runtime")]
        migrate::recovery::recover(&store)?;
        Ok(store)
    }

    #[cfg(any(test, feature = "snapshot"))]
    pub fn memory() -> Self {
        Self::init(Connection::open_in_memory().unwrap(), None).unwrap()
    }

    #[cfg(test)]
    pub(crate) fn set_busy_timeout_for_test(&self, d: std::time::Duration) {
        self.db.busy_timeout(d).unwrap();
    }

    #[cfg(test)]
    pub(crate) fn delete_fleet_suggestions_for_test(&self, public_id: &str) {
        self.db
            .execute(
                "DELETE FROM fleet_suggestions WHERE thread_id=?",
                [public_id],
            )
            .unwrap();
    }

    #[cfg(test)]
    pub(crate) fn line_taints_for_test(&self, line_id: i64) -> Result<taints::TaintSet> {
        taints::read_line_taint(&self.db, line_id)
    }

    #[cfg(test)]
    pub(crate) fn line_body_for_test(&self, line_id: i64) -> Option<String> {
        self.db
            .query_row("SELECT body FROM lines WHERE id=?", [line_id], |r| r.get(0))
            .ok()
    }

    #[cfg(test)]
    pub(crate) fn line_state_for_test(&self, line_id: i64) -> Option<String> {
        self.db
            .query_row("SELECT state FROM lines WHERE id=?", [line_id], |r| {
                r.get(0)
            })
            .ok()
    }

    #[cfg(all(test, feature = "native-runtime"))]
    pub(crate) fn clear_stop_quarantine_for_test(&self, thread_id: i64) {
        self.stop_quarantined_threads
            .borrow_mut()
            .remove(&thread_id);
    }

    #[cfg(all(test, feature = "native-runtime"))]
    pub(crate) fn set_before_finish_inner_hook_for_test(
        &self,
        hook: Option<Box<dyn FnMut() + Send>>,
    ) {
        *self.before_finish_inner_hook.borrow_mut() = hook;
    }

    #[cfg(all(test, feature = "native-runtime"))]
    pub(crate) fn set_before_restrictive_tx_hook_for_test(
        &self,
        hook: Option<Box<dyn FnMut() + Send>>,
    ) {
        *self.before_restrictive_tx_hook.borrow_mut() = hook;
    }

    fn init(db: Connection, lock: Option<Arc<DirectoryLock>>) -> Result<Self> {
        db.execute_batch(
            "
          PRAGMA foreign_keys=ON;
          PRAGMA secure_delete=ON;
          BEGIN IMMEDIATE;
          CREATE TABLE IF NOT EXISTS threads (
            id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL,
            updated INTEGER NOT NULL, pinned INTEGER NOT NULL DEFAULT 0,
            archived INTEGER NOT NULL DEFAULT 0
          );
          CREATE TABLE IF NOT EXISTS lines (
            id INTEGER PRIMARY KEY, thread INTEGER REFERENCES threads ON DELETE CASCADE,
            user INTEGER NOT NULL, body TEXT NOT NULL, state TEXT NOT NULL
          );
          CREATE INDEX IF NOT EXISTS transcript ON lines(thread,id);
          CREATE TABLE IF NOT EXISTS drafts (thread INTEGER PRIMARY KEY, body TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS task_window_drafts (
            thread INTEGER PRIMARY KEY REFERENCES drafts(thread) ON DELETE CASCADE
          );
          CREATE TABLE IF NOT EXISTS preferences (k TEXT PRIMARY KEY, v TEXT NOT NULL);
          COMMIT;",
        )
        .map_err(db_error)?;
        #[cfg(not(feature = "native-runtime"))]
        db.execute(
            "UPDATE lines SET state='上次生成意外中断' WHERE state='live'",
            [],
        )
        .map_err(db_error)?;
        #[cfg(feature = "native-runtime")]
        jobs::recover(&db)?;
        host_threads::init(&db)?;
        taints::init(&db)?;
        #[cfg(feature = "native-runtime")]
        host_config::init(&db)?;
        #[cfg(feature = "native-runtime")]
        {
            // These initializers do not manage transactions of their own.
            // Avoid a durable commit per schema statement on a fresh profile.
            let setup = db.unchecked_transaction().map_err(db_error)?;
            host_threads::reviews::init(&setup)?;
            fleet::init(&setup)?;
            host_resources::init(&setup)?;
            projects::init(&setup)?;
            quick_draft::init(&setup)?;
            packs::init(&setup)?;
            diagnostics::init(&setup)?;
            acp::init(&setup)?;
            acp_history::init(&setup)?;
            acp_drafts::init(&setup)?;
            acp_trust::init(&setup)?;
            plans::init(&setup)?;
            delivery::init(&setup)?;
            schedules::init(&setup)?;
            if lock.is_some() {
                migrate::recovery::init(&setup)?;
            }
            setup.commit().map_err(db_error)?;
        }
        #[cfg(feature = "native-runtime")]
        host_activity::init(&db)?;
        let initial_grant_seq = Self::current_grant_seq_in(&db)?;
        Ok(Self {
            #[cfg(feature = "native-runtime")]
            draft_project: projects::read_main_draft_project(&db)?,
            db,
            history_prefix: Default::default(),
            _lock: lock,
            seq: 0,
            runs: vec![],
            #[cfg(feature = "native-runtime")]
            recent_lines: std::collections::VecDeque::new(),
            selected: 0,
            #[cfg(feature = "native-runtime")]
            selected_public_id: None,
            #[cfg(feature = "native-runtime")]
            pending_terminal_repairs: std::cell::RefCell::new(std::collections::VecDeque::new()),
            #[cfg(feature = "native-runtime")]
            dispatched_side_effect_ops: std::cell::RefCell::new(std::collections::HashMap::new()),
            #[cfg(feature = "native-runtime")]
            uncertain_lines_in_memory: std::cell::RefCell::new(std::collections::HashSet::new()),
            nonblocking_depth: std::cell::Cell::new(0),
            #[cfg(feature = "native-runtime")]
            draft_pack: None,
            #[cfg(feature = "native-runtime")]
            diagnostic_key: Box::new(ring::hmac::Key::new(
                ring::hmac::HMAC_SHA256,
                uuid::Uuid::new_v4().as_bytes(),
            )),
            revocation_quarantine: std::cell::RefCell::new(std::collections::HashSet::new()),
            scoped_revocation_quarantines: std::cell::RefCell::new(Vec::new()),
            pending_unresolved_clears: std::cell::RefCell::new(Vec::new()),
            in_memory_grant_seq: std::cell::Cell::new(initial_grant_seq),
            next_quarantine_id: std::cell::Cell::new(0),
            revocation_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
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
            #[cfg(feature = "native-runtime")]
            retired_repair_tickets: std::cell::RefCell::new(Vec::new()),
            #[cfg(all(test, feature = "native-runtime"))]
            before_finish_inner_hook: std::cell::RefCell::new(None),
            #[cfg(all(test, feature = "native-runtime"))]
            before_restrictive_tx_hook: std::cell::RefCell::new(None),
            #[cfg(all(test, feature = "native-runtime"))]
            after_config_commit_hook: std::cell::RefCell::new(None),
            lines: Vec::new(),
        })
    }

    #[cfg(feature = "native-runtime")]
    pub fn directory(&self) -> Result<&Path> {
        self.db
            .path()
            .map(Path::new)
            .and_then(Path::parent)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| "配对需要独立的本地数据目录".into())
    }
    pub fn get(&self, k: &str) -> Result<Option<String>> {
        self.db
            .query_row("SELECT v FROM preferences WHERE k=?", [k], |r| r.get(0))
            .optional()
            .map_err(db_error)
    }

    pub fn set(&self, k: &str, v: &str) -> Result<()> {
        self.ensure_pending_unresolved_clears_flushed()?;
        Self::write_pref_in(&self.db, k, v)
    }

    pub(crate) fn write_pref_in(db: &Connection, k: &str, v: &str) -> Result<()> {
        let changed = db
            .execute(
                "INSERT OR REPLACE INTO preferences(k, v) VALUES (?1, ?2)",
                params![k, v],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err("未能保存本机设置项。".into());
        }
        let persisted: Option<String> = db
            .query_row("SELECT v FROM preferences WHERE k=?", [k], |r| r.get(0))
            .optional()
            .map_err(db_error)?;
        if persisted.as_deref() != Some(v) {
            return Err("本机设置项持久化校验失败。".into());
        }
        Ok(())
    }

    pub(crate) const RESEARCH_PREF_V1: &'static str = "desktop_public_research_v1";
    pub(crate) const RESEARCH_PREF_V2: &'static str = "desktop_public_research_v2";

    /// Atomically invalidate any unbound pre-upgrade legacy v1 research consent
    /// inside an existing SQLite transaction so saving or importing a new
    /// connection can NEVER rebind old consent to the new receiver (P0-D).
    pub(crate) fn invalidate_unbound_legacy_in(db: &Connection) -> Result<()> {
        const DISABLED_V2: &str = r#"{"proxy_compat":false,"receiver_fingerprint":null,"search_providers":[],"surfaces":[]}"#;
        let has_v2: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM preferences WHERE k=?)",
                [Self::RESEARCH_PREF_V2],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if has_v2 {
            return Ok(());
        }
        let has_v1: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM preferences WHERE k=?)",
                [Self::RESEARCH_PREF_V1],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if has_v1 {
            Self::write_pref_in(db, Self::RESEARCH_PREF_V2, DISABLED_V2)?;
        }
        Ok(())
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn invalidate_unbound_legacy_research(&self) -> Result<()> {
        self.ensure_pending_unresolved_clears_flushed()?;
        Self::invalidate_unbound_legacy_in(&self.db)
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn set_preferences_atomic(&self, pairs: &[(&str, &str)]) -> Result<()> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let pinned_minutes = Self::pinned_minutes_fingerprint_in(&tx)?;
        let materialized =
            self.materialize_pending_unresolved_clears_in(&tx, pinned_minutes.as_deref())?;
        for (k, v) in pairs {
            Self::write_pref_in(&tx, k, v)?;
        }
        tx.commit().map_err(db_error)?;
        self.commit_materialized_unresolved_clears(&materialized);
        Ok(())
    }

    #[cfg(test)]
    pub fn set_connection(&self, base: &str, model: &str) -> Result<()> {
        self.apply_local_connection(base, model, false)
    }

    pub(crate) fn apply_local_connection(
        &self,
        base: &str,
        model: &str,
        runtime_changed: bool,
    ) -> Result<()> {
        // A remote authorization must never become a startup preference.
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let pinned_minutes = Self::pinned_minutes_fingerprint_in(&tx)?;
        let materialized =
            self.materialize_pending_unresolved_clears_in(&tx, pinned_minutes.as_deref())?;
        let new_seq = Self::write_connection_in_with_keep(
            &tx,
            base,
            model,
            pinned_minutes.as_deref(),
            self.in_memory_grant_seq.get(),
            runtime_changed,
        )?;
        tx.commit().map_err(db_error)?;
        self.commit_materialized_unresolved_clears(&materialized);
        if let Some(seq) = new_seq {
            self.in_memory_grant_seq
                .set(self.in_memory_grant_seq.get().max(seq));
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub(super) fn write_connection_in(db: &Connection, base: &str, model: &str) -> Result<()> {
        let pinned_minutes = Self::pinned_minutes_fingerprint_in(db)?;
        let _ = Self::write_connection_in_with_keep(
            db,
            base,
            model,
            pinned_minutes.as_deref(),
            0,
            false,
        )?;
        Ok(())
    }

    pub(super) fn write_connection_in_with_keep(
        db: &Connection,
        base: &str,
        model: &str,
        keep_minutes_fp: Option<&str>,
        min_seq_floor: u64,
        runtime_changed: bool,
    ) -> Result<Option<u64>> {
        crate::inference::validate_base(base)?;
        let old_base: Option<String> = db
            .query_row("SELECT v FROM preferences WHERE k='base'", [], |r| r.get(0))
            .optional()
            .map_err(db_error)?;
        let old_model: Option<String> = db
            .query_row("SELECT v FROM preferences WHERE k='model'", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db_error)?;
        // Keys and remote overrides are session-only. Changing either can
        // replace the live receiver without changing these two preferences.
        let receiver_changed = runtime_changed
            || old_base.as_deref() != Some(base)
            || old_model.as_deref() != Some(model);
        let mut recorded_cutoff = None;
        if receiver_changed {
            let had_prior_state: bool = old_base.is_some()
                || old_model.as_deref().is_some_and(|m| !m.is_empty())
                || db
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM receiver_grants)
                         OR EXISTS(SELECT 1 FROM preferences WHERE k IN (?1, ?2))",
                        params![Self::RESEARCH_PREF_V1, Self::RESEARCH_PREF_V2],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
            if had_prior_state {
                // Commit receiver invalidation evidence ATOMICALLY with `base`/`model` across
                // ALL feature builds (`R26-P1-01`, `R26-P1-02`, `R26-P1-03`, `R27-P1-05`):
                // if epoch bump, invalidation marker, or durable grant-revocation watermark fails,
                // the ENTIRE receiver update rolls back!
                Self::bump_receiver_epoch_in(db)?;
                Self::record_receiver_invalidation_in(db)?;
                let keep: Vec<String> = keep_minutes_fp.into_iter().map(str::to_owned).collect();
                let cutoff = Self::record_durable_receiver_revocation_in(
                    db,
                    "all_except",
                    "",
                    &keep,
                    min_seq_floor,
                )?;
                recorded_cutoff = Some(cutoff);
            }
        }
        Self::invalidate_unbound_legacy_in(db)?;
        let written = db
            .execute(
                "INSERT INTO preferences(k, v) VALUES ('base', ?1), ('model', ?2)
                 ON CONFLICT(k) DO UPDATE SET v=excluded.v",
                params![base, model],
            )
            .map_err(db_error)?;
        if written != 2 {
            return Err("未能完整保存模型连接".into());
        }
        let persisted_base: Option<String> = db
            .query_row("SELECT v FROM preferences WHERE k='base'", [], |r| r.get(0))
            .optional()
            .map_err(db_error)?;
        let persisted_model: Option<String> = db
            .query_row("SELECT v FROM preferences WHERE k='model'", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db_error)?;
        if persisted_base.as_deref() != Some(base) || persisted_model.as_deref() != Some(model) {
            return Err("模型连接持久化校验失败。".into());
        }
        Ok(recorded_cutoff)
    }

    pub fn public_id(&self, id: i64) -> Result<String> {
        self.db
            .query_row(
                "SELECT public_id FROM host_threads WHERE thread=?",
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)
    }

    fn history_version(&self) -> Option<(u64, i64)> {
        // total_changes covers our connection, data_version covers other writers.
        if !self.db.is_autocommit() {
            return None;
        }
        let version = self
            .db
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .ok()?;
        Some((self.db.total_changes(), version))
    }

    pub fn list(&self, query: &str, archived: bool) -> Result<Vec<Thread>> {
        let query = ThreadLookup::list_query(query);
        let lookup = ThreadLookup::new(query);
        // IDs can START matching at four characters even when a shorter
        // prefix had no hits. Never narrow an ID lookup by text results.
        let version = if !query.is_empty() && query.len() <= 512 && lookup.id.is_none() {
            self.history_version()
        } else {
            None
        };
        let mut prefix = self.history_prefix.take().filter(|p| {
            Some(p.version) == version && p.archived == archived && query.starts_with(&p.query)
        });
        let rows = self.list_threads(
            query,
            archived,
            lookup,
            prefix.as_ref().map(|p| p.ids.as_str()),
        )?;
        if let Some(version) = version {
            if self.history_version() != Some(version) {
                return self.list_threads(query, archived, ThreadLookup::new(query), None);
            }
            if prefix.is_none() && rows.len() <= 2048 {
                let ids = rows.iter().map(|r| r.id).collect::<Vec<_>>();
                prefix = serde_json::to_string(&ids).ok().map(|ids| HistoryPrefix {
                    query: query.to_owned(),
                    archived,
                    version,
                    ids,
                });
            }
            self.history_prefix.replace(prefix);
        }
        Ok(rows)
    }

    fn list_threads(
        &self,
        query: &str,
        archived: bool,
        lookup: ThreadLookup<'_>,
        ids: Option<&str>,
    ) -> Result<Vec<Thread>> {
        let scope = if ids.is_some() {
            "t.id IN (SELECT value FROM json_each(?5))"
        } else {
            "?5 IS NULL"
        };
        // SQLite lower() only changes ASCII letters. Avoid copying every
        // message through it for a Chinese, numeric or punctuation-only query.
        // Only the function name varies. Bind the folded term separately from
        // the original public ID so a case-sensitive ID hit still ranks first.
        let fold_ascii = query.bytes().any(|b| b.is_ascii_alphabetic());
        let fold = if fold_ascii { "lower" } else { "" };
        let needle = query.to_ascii_lowercase();
        #[cfg(feature = "native-runtime")]
        let (project, joins) = (
            "b.project_id, CASE WHEN p.archived_at IS NULL THEN p.name ELSE p.name || '（已归档）' END",
            "LEFT JOIN project_bindings b ON b.thread=t.id LEFT JOIN projects p ON p.id=b.project_id",
        );
        #[cfg(not(feature = "native-runtime"))]
        let (project, joins) = ("NULL, NULL", "");
        #[cfg(feature = "native-runtime")]
        let acp = ", CASE WHEN t.title = 'ACP 对话' OR t.title GLOB 'ACP 对话 ([0-9]*)'
                     THEN (SELECT a.name FROM acp_history a WHERE a.thread=t.id
                          AND a.project IS b.project_id ORDER BY a.job DESC LIMIT 1) END";
        #[cfg(not(feature = "native-runtime"))]
        let acp = "";
        let mut stmt = self
            .db
            .prepare(&format!(
                "SELECT t.id,COALESCE(NULLIF(t.title,''),'新对话'),t.updated,t.pinned,h.public_id,{} AS id_rank,
                   COALESCE((SELECT state='上次生成意外中断' FROM lines WHERE thread=t.id ORDER BY id DESC LIMIT 1),0),
                   hit.id,
                   substr(hit.body,max(1,instr({fold}(hit.body),?2)-6),length(?2)+48),
                   {project} AS history_project, json_extract(h.metadata,'$.topic_folder'),
                   json_extract(h.metadata,'$.user_tags'), json_extract(h.metadata,'$.digest.tags') {acp}
                 FROM threads t
                 JOIN host_threads h ON h.thread=t.id
                 {joins}
                 LEFT JOIN lines hit ON hit.id=CASE WHEN ?2<>'' THEN (
                   SELECT id FROM lines WHERE thread=t.id AND instr({fold}(body),?2)>0
                   ORDER BY id LIMIT 1) END
                 WHERE t.archived=?1 AND h.trashed IS NULL AND {scope}
                   AND NOT EXISTS(SELECT 1 FROM native_workers w WHERE w.child=t.id)
                   AND (?2='' OR id_rank>0 OR instr({fold}(t.title),?2)>0
                     OR instr({fold}(history_project),?2)>0
                     OR instr({fold}(json_extract(h.metadata,'$.topic_folder')),?2)>0
                     OR instr({fold}(json_extract(h.metadata,'$.digest.tldr')),?2)>0
                     OR EXISTS(SELECT 1 FROM json_each(h.metadata,'$.user_tags')
                               WHERE type='text' AND instr({fold}(value),?2)>0)
                     OR EXISTS(SELECT 1 FROM json_each(h.metadata,'$.digest.tags')
                               WHERE type='text' AND instr({fold}(value),?2)>0)
                     OR EXISTS(SELECT 1 FROM json_each(h.metadata,'$.digest.bullets')
                               WHERE type='text' AND instr({fold}(value),?2)>0)
                     OR hit.id IS NOT NULL)
                 ORDER BY id_rank DESC, t.pinned DESC, t.updated DESC, t.id DESC",
                ThreadLookup::SQL
            ))
            .map_err(db_error)?;
        stmt.query_map(
            params![archived, needle, lookup.id, lookup.prefix, ids],
            |r| {
                let stamp: i64 = r.get(2)?;
                let date = chrono::DateTime::from_timestamp_millis(stamp)
                    .map(|d| d.with_timezone(&Local).format("%Y-%m-%d").to_string())
                    .unwrap_or_default();
                let hit = if let Some(line) = r.get::<_, Option<i64>>(7)? {
                    let body = r.get::<_, String>(8)?;
                    let start = if fold_ascii {
                        body.to_ascii_lowercase().find(&needle)
                    } else {
                        body.find(&needle)
                    };
                    start.map(|start| HistoryHit::new(line, &body, start, needle.len()))
                } else {
                    None
                };
                let mut tags = Vec::new();
                for column in [12, 13] {
                    if let Ok(raw) = r.get::<_, String>(column)
                        && let Ok(values) = serde_json::from_str::<Vec<String>>(&raw)
                    {
                        tags.extend(values);
                    }
                }
                Ok(Thread {
                    #[cfg(feature = "native-runtime")]
                    acp_name: r.get(14)?,
                    id: r.get(0)?,
                    public_id: r.get(4)?,
                    title: r.get(1)?,
                    date,
                    project_id: r.get(9)?,
                    project: r.get(10)?,
                    folder: r.get(11)?,
                    tags,
                    pinned: r.get(3)?,
                    interrupted: r.get(6)?,
                    hit,
                })
            },
        )
        .map_err(db_error)?
        .collect::<rusqlite::Result<_>>()
        .map_err(db_error)
    }

    pub fn select(&mut self, id: i64) -> Result<()> {
        self.lines = self.read_lines(id)?;
        self.selected = id;
        #[cfg(feature = "native-runtime")]
        {
            self.selected_public_id = if id == 0 {
                None
            } else {
                self.public_id(id).ok()
            };
        }
        Ok(())
    }
    /// Pure in-memory lookup of the currently selected conversation's public ID
    /// (ZERO SQLite I/O — `R10-P1-04`), refreshed on `select()` and `activate()`.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn selected_public_id_cached(&self) -> Option<&str> {
        if self.selected == 0 {
            return None;
        }
        if let Some(pid) = self.selected_public_id.as_deref() {
            return Some(pid);
        }
        self.runs
            .iter()
            .find(|r| r.thread == self.selected)
            .and_then(|r| r.public_id.as_deref())
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn last_interrupted_task_window(&self, thread: i64) -> Result<bool> {
        self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM desktop_task_window_turns w JOIN lines l ON l.id=w.line
             WHERE l.id=(SELECT MAX(id) FROM lines WHERE thread=?1) AND l.user=0
             AND l.state NOT IN ('', 'live'))",
            [thread],
            |row| row.get(0),
        ).map_err(db_error)
    }

    fn read_lines(&self, id: i64) -> Result<Vec<Line>> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT id,user,body,state,EXISTS(SELECT 1 FROM desktop_web_turns WHERE line=lines.id),
                      EXISTS(SELECT 1 FROM desktop_app_turns WHERE line=lines.id),
                      (SELECT mask FROM line_taints WHERE line=lines.id),
                      EXISTS(SELECT 1 FROM public_query_turns WHERE line=lines.id),
                      EXISTS(SELECT 1 FROM desktop_task_window_turns WHERE line=lines.id)
                      FROM lines WHERE thread=? ORDER BY id",
            )
            .map_err(db_error)?;
        let mut lines: Vec<Line> = stmt
            .query_map([id], |r| {
                let mask: Option<i64> = r.get(6)?;
                Ok(Line {
                    id: r.get(0)?,
                    user: r.get(1)?,
                    body: r.get(2)?,
                    state: r.get(3)?,
                    desktop_web: r.get(4)?,
                    desktop_app: r.get(5)?,
                    public_query: r.get(7)?,
                    task_window: r.get(8)?,
                    taints: taints::TaintSet::from_db(mask),
                })
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)?;
        if id != 0
            && lines.is_empty()
            && !self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?)",
                    [id],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_error)?
        {
            return Err("找不到这段对话".into());
        }
        let mut inactive = lines.len();
        if let Some(run) = self.runs.iter().find(|r| r.thread == id)
            && let Some(last) = lines.last_mut()
        {
            last.body.clone_from(&run.body);
            inactive -= 1;
        }
        for line in lines[..inactive]
            .iter_mut()
            .filter(|line| line.state == "live")
        {
            line.state = UNSAVED_STOP.into();
        }
        Ok(lines)
    }

    pub fn draft(&self) -> Result<String> {
        self.draft_and_window().map(|(text, _)| text)
    }

    pub(crate) fn draft_and_window(&self) -> Result<(String, bool)> {
        Ok(self
            .db
            .query_row(
                "SELECT d.body, w.thread IS NOT NULL FROM drafts d
                 LEFT JOIN task_window_drafts w USING(thread) WHERE d.thread=?",
                [self.selected],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_error)?
            .unwrap_or_default())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn save_draft(&self, body: &str) -> Result<()> {
        self.save_draft_with_taints(body, &taints::TaintSet::public())
    }

    /// Atomically persist draft text and its provenance mask in a single transaction.
    /// Explicitly stores `mask=0` for newly saved clean drafts so pre-upgrade
    /// drafts lacking a `draft_taints` row fail closed as `UnknownLegacy`.
    pub(crate) fn save_draft_with_taints(
        &self,
        body: &str,
        taints: &taints::TaintSet,
    ) -> Result<()> {
        self.save_editor_draft(body, taints, false)
    }

    pub(crate) fn save_editor_draft(
        &self,
        body: &str,
        taints: &taints::TaintSet,
        background: bool,
    ) -> Result<()> {
        self.ensure_pending_unresolved_clears_flushed()?;
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        if body.is_empty() {
            tx.execute("DELETE FROM drafts WHERE thread=?", [self.selected])
                .map_err(db_error)?;
            tx.execute("DELETE FROM draft_taints WHERE thread=?", [self.selected])
                .map_err(db_error)?;
        } else {
            let body_changed = tx
                .execute(
                    "INSERT INTO drafts(thread, body) VALUES (?1, ?2)
                     ON CONFLICT(thread) DO UPDATE SET body=excluded.body",
                    params![self.selected, body],
                )
                .map_err(db_error)?;
            if body_changed != 1 {
                return Err("未能保存草稿正文。".into());
            }
            let mask = taints.to_mask();
            let mask_changed = tx
                .execute(
                    "INSERT INTO draft_taints(thread, mask) VALUES (?1, ?2)
                     ON CONFLICT(thread) DO UPDATE SET mask=excluded.mask",
                    params![self.selected, mask],
                )
                .map_err(db_error)?;
            if mask_changed != 1 {
                return Err("未能保存草稿来源分类。".into());
            }
            if background {
                tx.execute(
                    "INSERT OR IGNORE INTO task_window_drafts(thread) VALUES(?)",
                    [self.selected],
                )
                .map_err(db_error)?;
            } else {
                tx.execute(
                    "DELETE FROM task_window_drafts WHERE thread=?",
                    [self.selected],
                )
                .map_err(db_error)?;
            }
            let persisted: Option<(String, Option<i64>, bool)> = tx
                .query_row(
                    "SELECT d.body, t.mask, w.thread IS NOT NULL FROM drafts d
                     LEFT JOIN draft_taints t ON t.thread = d.thread
                     LEFT JOIN task_window_drafts w ON w.thread = d.thread
                     WHERE d.thread=?",
                    [self.selected],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(db_error)?;
            if persisted
                .as_ref()
                .is_none_or(|(b, m, w)| b != body || *m != Some(mask) || *w != background)
            {
                return Err("草稿与来源分类持久化校验失败，已回滚保存。".into());
            }
        }
        tx.commit().map_err(db_error)?;
        Ok(())
    }

    pub fn rename(&self, title: &str) -> Result<()> {
        if title.trim().is_empty() || title.chars().count() > 120 {
            return Err("请输入 1 到 120 个字的标题".into());
        }
        self.ensure_pending_unresolved_clears_flushed()?;
        changed_thread(self.db.execute(
            "UPDATE threads SET title=? WHERE id=?",
            params![title.trim(), self.selected],
        ))
    }
    pub fn pin(&self) -> Result<()> {
        self.ensure_pending_unresolved_clears_flushed()?;
        changed_thread(self.db.execute(
            "UPDATE threads SET pinned=1-pinned WHERE id=?",
            [self.selected],
        ))
    }
    pub fn archive(&mut self, archived: bool) -> Result<()> {
        if self.sending() {
            return Err("请先停止当前回复".into());
        }
        #[cfg(feature = "native-runtime")]
        self.ensure_parent_removable(self.selected)?;
        self.ensure_pending_unresolved_clears_flushed()?;
        changed_thread(self.db.execute(
            "UPDATE threads SET archived=? WHERE id=?",
            params![archived, self.selected],
        ))?;
        self.select(0)
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn collect_deleted_scope_in(
        tx: &rusqlite::Connection,
        thread_id: i64,
    ) -> Result<(Vec<i64>, Vec<i64>)> {
        let mut t_stmt = tx
            .prepare("SELECT child FROM native_workers WHERE parent=?1")
            .map_err(db_error)?;
        let mut tids = t_stmt
            .query_map([thread_id], |r| r.get::<_, i64>(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        tids.push(thread_id);
        let mut stmt = tx
            .prepare(
                "SELECT id FROM lines
                 WHERE thread=?1
                    OR thread IN (SELECT child FROM native_workers WHERE parent=?1)",
            )
            .map_err(db_error)?;
        let lids = stmt
            .query_map([thread_id], |r| r.get::<_, i64>(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        Ok((tids, lids))
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn retire_deleted_thread_state(
        &self,
        deleted_threads: &[i64],
        deleted_lines: &[i64],
    ) {
        self.purge_in_memory_mirrors_for_lines(deleted_lines);
        // Retire any orphaned `PendingTerminalRepair` and quarantine entries for the
        // deleted thread (and child workers) (`R15-P1-02`), recording retired tickets
        // so `Host::op_ledger` reclaims any retained `InFlight` entries (`R16-P2-01`)!
        {
            let mut repairs = self.pending_terminal_repairs.borrow_mut();
            let mut retired = self.retired_repair_tickets.borrow_mut();
            repairs.retain(|r| {
                if deleted_threads.contains(&r.thread) {
                    retired.push(r.ticket);
                    false
                } else {
                    true
                }
            });
        }
        for tid in deleted_threads {
            self.stop_quarantined_threads.borrow_mut().remove(tid);
            self.pending_quarantine_rechecks.borrow_mut().remove(tid);
        }
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn take_retired_repair_tickets(&self) -> Vec<u64> {
        std::mem::take(&mut *self.retired_repair_tickets.borrow_mut())
    }

    #[cfg(any(test, not(feature = "native-runtime")))]
    pub fn delete(&mut self) -> Result<()> {
        if self.sending() || self.selected == 0 {
            return Err("当前对话不能删除".into());
        }
        #[cfg(feature = "native-runtime")]
        self.ensure_parent_removable(self.selected)?;
        self.ensure_pending_unresolved_clears_flushed()?;
        let tx = self.db.transaction().map_err(db_error)?;
        #[cfg(feature = "native-runtime")]
        let (deleted_threads, deleted_lines) = Self::collect_deleted_scope_in(&tx, self.selected)?;
        tx.execute("DELETE FROM drafts WHERE thread=?", [self.selected])
            .map_err(db_error)?;
        changed_thread(tx.execute("DELETE FROM threads WHERE id=?", [self.selected]))?;
        tx.commit().map_err(db_error)?;
        #[cfg(feature = "native-runtime")]
        self.retire_deleted_thread_state(&deleted_threads, &deleted_lines);
        self.select(0)
    }

    pub fn busy(&self) -> bool {
        !self.runs.is_empty()
    }
    pub fn sending(&self) -> bool {
        self.runs.iter().any(|r| r.thread == self.selected)
    }
    #[cfg(feature = "native-runtime")]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn begin_web(&mut self, body: &str) -> Result<Request> {
        self.begin_web_with_taint(body, taints::TaintSet::public(), false)
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn begin_web_with_taint(
        &mut self,
        body: &str,
        extra_taint: taints::TaintSet,
        task_window: bool,
    ) -> Result<Request> {
        self.begin_for(
            self.selected,
            body,
            false,
            Submission {
                extra_taint,
                task_window,
                ..Submission::desktop(crate::Delivery::Chrome)
            },
            true,
            None,
        )
    }

    #[cfg(all(target_os = "macos", feature = "native-runtime"))]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn begin_app(&mut self, body: &str) -> Result<Request> {
        self.begin_app_with_taint(body, taints::TaintSet::public())
    }

    #[cfg(all(target_os = "macos", feature = "native-runtime"))]
    pub(crate) fn begin_app_with_taint(
        &mut self,
        body: &str,
        extra_taint: taints::TaintSet,
    ) -> Result<Request> {
        self.begin_for(
            self.selected,
            body,
            false,
            Submission {
                extra_taint,
                ..Submission::desktop(crate::Delivery::App)
            },
            true,
            None,
        )
    }

    pub fn begin(&mut self, body: &str, retry: bool) -> Result<Request> {
        self.begin_with_taint(body, retry, taints::TaintSet::public())
    }

    pub(crate) fn begin_with_taint(
        &mut self,
        body: &str,
        retry: bool,
        extra_taint: taints::TaintSet,
    ) -> Result<Request> {
        if retry && let Some(reply) = self.lines.last() {
            reply.check_replay()?;
        }
        self.begin_for(
            self.selected,
            body,
            retry,
            Submission {
                extra_taint,
                ..Submission::default()
            },
            true,
            None,
        )
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn begin_public_research(&mut self, body: &str) -> Result<Request> {
        self.begin_public_attempt(body, false)
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn begin_public_attempt(&mut self, body: &str, retry: bool) -> Result<Request> {
        self.begin_for(
            self.selected,
            body,
            retry,
            Submission {
                public_research: true,
                ..Submission::default()
            },
            true,
            None,
        )
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn add_line_taint(&mut self, ticket: u64, class: taints::TaintClass) -> Result<()> {
        self.add_line_taints(ticket, &taints::TaintSet::singleton(class))
    }

    #[cfg_attr(not(feature = "native-runtime"), allow(dead_code))]
    pub(crate) fn add_line_taints(&mut self, ticket: u64, extra: &taints::TaintSet) -> Result<()> {
        if extra.is_public() {
            return Ok(());
        }
        let Some(run) = self.runs.iter().find(|r| r.ticket == ticket) else {
            return Err("会话状态已失效，无法记录敏感数据来源。".into());
        };
        self.ensure_pending_unresolved_clears_flushed()?;
        let merged = taints::merge_line_taint(&self.db, run.row, extra)?;
        if run.thread == self.selected
            && let Some(last) = self.lines.last_mut()
        {
            last.taints = merged;
        }
        Ok(())
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn active_line_taints_for_ticket(&self, ticket: u64) -> Result<taints::TaintSet> {
        let Some(run) = self.runs.iter().find(|r| r.ticket == ticket) else {
            return Err("会话已停止或已失效，已阻止继续发送模型请求。".into());
        };
        taints::read_line_taint(&self.db, run.row)
    }

    /// Shared bounded completed-turn history selection (max 32 pairs, 192 KiB total)
    /// used identically by both `begin_for` and prospective disclosure validation
    /// (`Main` + `Mini`) so pre-send validation never diverges from the actual
    /// outgoing model context window (`R25-P2-01`, `R25-P2-02`).
    fn select_completed_history_pairs<T: std::borrow::Borrow<Line>>(
        history: &[T],
        body_len: usize,
        public_research: bool,
    ) -> Result<Vec<(&Line, &Line)>> {
        let (turns, remainder) = history.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err("对话记录不完整，请重新核对历史".into());
        }
        let mut pairs = Vec::new();
        let mut total = body_len;
        for pair in turns.iter().rev() {
            let user_line = pair[0].borrow();
            let assistant_line = pair[1].borrow();
            if !user_line.user || assistant_line.user {
                return Err("对话角色异常，请重新核对历史".into());
            }
            if !assistant_line.state.is_empty() {
                continue;
            }
            if public_research
                && (!user_line.taints.is_public() || !assistant_line.taints.is_public())
            {
                continue;
            }
            total += user_line.body.len() + assistant_line.body.len();
            if total > 192 * 1024 || pairs.len() == 32 {
                break;
            }
            pairs.push((user_line, assistant_line));
        }
        Ok(pairs)
    }

    /// Compute prospective outgoing taints BEFORE persisting a new turn or
    /// retry, using the EXACT SAME bounded 32-pair / 192 KiB
    /// history selector and pack taint projection as `begin_for` (`R3-P1-02`, `R25-P2-01`, `R25-P2-02`).
    pub(crate) fn preview_submit_taints(
        &self,
        thread: i64,
        foreground: bool,
        retry: bool,
        body_len: usize,
        extra_taint: &taints::TaintSet,
        adds_private_local: bool,
    ) -> Result<taints::TaintSet> {
        let mut union = extra_taint.clone();
        if adds_private_local {
            union.insert(taints::TaintClass::PrivateLocal);
        }
        #[cfg(feature = "native-runtime")]
        if !(thread == 0 && !foreground) {
            union.union_with(&self.pack_taints(thread)?);
        }
        #[cfg(not(feature = "native-runtime"))]
        let _ = foreground;
        if thread <= 0 {
            return Ok(union);
        }
        let lines = self.read_lines(thread)?;
        let effective_body_len = if retry {
            lines
                .iter()
                .rev()
                .nth(1)
                .map(|l| {
                    union.union_with(&l.taints);
                    l.body.len()
                })
                .unwrap_or(0)
        } else {
            body_len
        };
        #[cfg(feature = "native-runtime")]
        let history = host_threads::reviews::dialogue(&self.db, thread, &lines)?;
        #[cfg(not(feature = "native-runtime"))]
        let history = lines;
        let pairs = Self::select_completed_history_pairs(&history, effective_body_len, false)?;
        for (user_line, assistant_line) in pairs {
            union.union_with(&user_line.taints);
            union.union_with(&assistant_line.taints);
        }
        Ok(union)
    }

    #[cfg(test)]
    pub(crate) fn exec_sql_for_test(&self, sql: &str) -> Result<()> {
        self.db.execute_batch(sql).map_err(db_error)
    }

    #[cfg(test)]
    pub(crate) fn query_i64_for_test(&self, sql: &str) -> i64 {
        self.db
            .query_row(sql, [], |r| r.get(0))
            .expect("query_i64_for_test failed")
    }

    #[cfg(test)]
    pub(crate) fn query_string_for_test(&self, sql: &str) -> String {
        self.db
            .query_row(sql, [], |r| r.get(0))
            .expect("query_string_for_test failed")
    }

    #[cfg(test)]
    pub(crate) fn vacuum_snapshot_for_crash_test(&self, target_file: &Path) -> Result<()> {
        // Resolve system directory aliases (e.g. `/var` -> `/private/var` on macOS)
        // because `self.db` is opened with `SQLITE_OPEN_NOFOLLOW`, which `VACUUM INTO` inherits.
        let parent = target_file.parent().ok_or("missing snapshot parent dir")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let canonical_target = parent
            .canonicalize()
            .map_err(|e| e.to_string())?
            .join(target_file.file_name().ok_or("missing snapshot filename")?);
        let path_str = canonical_target
            .to_str()
            .ok_or("invalid path")?
            .replace('\'', "''");
        self.db
            .execute_batch(&format!("VACUUM INTO '{path_str}';"))
            .map_err(db_error)
    }

    #[cfg(test)]
    pub(crate) fn thread_line_taints(&self, thread: i64) -> Result<Vec<(i64, taints::TaintSet)>> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT l.id, t.mask FROM lines l LEFT JOIN line_taints t ON t.line=l.id
                 WHERE l.thread=? ORDER BY l.id",
            )
            .map_err(db_error)?;
        stmt.query_map([thread], |r| {
            let mask: Option<i64> = r.get(1)?;
            Ok((r.get(0)?, taints::TaintSet::from_db(mask)))
        })
        .map_err(db_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_error)
    }

    #[cfg(test)]
    pub(crate) fn drop_line_taints_for_test(&self, line: i64) {
        self.db
            .execute("DELETE FROM line_taints WHERE line=?", [line])
            .unwrap();
    }
    #[cfg(all(test, feature = "native-runtime"))]
    pub(crate) fn begin_quick(
        &mut self,
        thread: &str,
        body: &str,
    ) -> Result<(Request, host_threads::Turn)> {
        // Journal-only turns (including a reply from another window) do not
        // own Mini's editor. Only a validated editor submission consumes it.
        self.commit_quick(thread, body, Submission::default())
    }

    #[cfg(all(test, feature = "native-runtime"))]
    pub(crate) fn begin_quick_with(
        &mut self,
        thread: &str,
        body: &str,
        project: Option<(&str, i64)>,
        files: Option<(&[String], &str, &str)>,
    ) -> Result<(Request, host_threads::Turn)> {
        self.begin_quick_turn(thread, body, project, files, crate::Delivery::Text)
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn begin_main_files(
        &mut self,
        body: &str,
        files: &crate::mini::chat::Files,
        extra_taint: taints::TaintSet,
    ) -> Result<Request> {
        let receipt = local_receipt(body, &files.names, &files.digest)?;
        let display = format!("{}\n📎 {}", body, files.names.join(", "));
        let submission = Submission {
            extra_taint,
            attachment: Some(&receipt),
            ..Submission::desktop(crate::Delivery::Text)
        };
        self.begin_for(self.selected, &display, false, submission, true, None)
            .map(|req| req.with_reference(Some(&files.background)))
    }

    /// Only the validated local file selection for this request is accepted.
    /// The caller sends its pictures to inference directly, never to SQLite.
    #[cfg(all(test, feature = "native-runtime"))]
    pub(crate) fn begin_quick_turn(
        &mut self,
        thread: &str,
        body: &str,
        project: Option<(&str, i64)>,
        files: Option<(&[String], &str, &str)>,
        delivery: crate::Delivery,
    ) -> Result<(Request, host_threads::Turn)> {
        self.begin_quick_turn_with_taint(
            thread,
            body,
            project,
            files,
            delivery,
            taints::TaintSet::public(),
        )
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn begin_quick_turn_with_taint(
        &mut self,
        thread: &str,
        body: &str,
        project: Option<(&str, i64)>,
        files: Option<(&[String], &str, &str)>,
        delivery: crate::Delivery,
        extra_taint: taints::TaintSet,
    ) -> Result<(Request, host_threads::Turn)> {
        if !thread.is_empty() {
            if project.is_some() {
                return Err("请先在项目菜单中调整当前对话的归属。".into());
            }
            self.quick_target(thread)?.reply()?;
        }
        let mut submission = Submission {
            consume_mini_draft: true,
            project,
            public_research: matches!(
                delivery,
                crate::Delivery::Automatic | crate::Delivery::PublicBrowse
            ) && files.is_none()
                && extra_taint.is_public(),
            extra_taint,
            ..Submission::desktop(delivery)
        };
        let Some((names, reference, digest)) = files else {
            return self.commit_quick(thread, body, submission);
        };
        if submission.desktop_web || submission.desktop_app {
            return Err("操作网页或应用前请移除附件，或选择仅发送对话。".into());
        }
        let receipt = local_receipt(body, names, digest)?;
        submission.attachment = Some(&receipt);
        let display = format!("{}\n📎 {}", body, names.join(", "));
        let (request, turn) = self.commit_quick(thread, &display, submission)?;
        Ok((request.with_reference(Some(reference)), turn))
    }

    #[cfg(feature = "native-runtime")]
    fn commit_quick(
        &mut self,
        thread: &str,
        body: &str,
        submission: Submission<'_>,
    ) -> Result<(Request, host_threads::Turn)> {
        let id = if thread.is_empty() {
            0
        } else {
            self.host_id(thread, false)?
        };
        let request = self.begin_for(id, body, false, submission, false, None)?;
        // Host identifiers are minted by the same SQLite triggers as a
        // normal desktop turn. If they cannot be read, do not start a model
        // or leave a live ticket that no window can address.
        match self.host_turn(request.ticket) {
            Ok(turn) => Ok((request, turn)),
            Err(error) => {
                request.cancel.store(true, Ordering::Release);
                if self.finish(request.ticket, Err(error.clone())).is_err() {
                    self.discard_cancelled_ticket(request.ticket);
                }
                Err(error)
            }
        }
    }

    /// Hand off a draft without selecting it or starting a turn. The window
    /// owner first stashes its own editor and verifies any live ticket.
    #[cfg(feature = "native-runtime")]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn expand_quick(
        &self,
        thread: &str,
        project: Option<(&str, i64)>,
        draft: &str,
    ) -> Result<i64> {
        self.expand_quick_with_taints(thread, project, draft, &taints::TaintSet::public())
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn expand_quick_with_taints(
        &self,
        thread: &str,
        project: Option<(&str, i64)>,
        draft: &str,
        draft_taints: &taints::TaintSet,
    ) -> Result<i64> {
        self.expand_editor_draft(thread, project, draft, Some(draft_taints))
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn expand_editor_draft(
        &self,
        thread: &str,
        project: Option<(&str, i64)>,
        draft: &str,
        mini_taints: Option<&taints::TaintSet>,
    ) -> Result<i64> {
        if draft.len() > 128 * 1024 {
            return Err("请将草稿缩短至 128 KB 以内再展开。".into());
        }
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let pinned_minutes = Self::pinned_minutes_fingerprint_in(&tx)?;
        let materialized =
            self.materialize_pending_unresolved_clears_in(&tx, pinned_minutes.as_deref())?;
        let id = if thread.is_empty() {
            // Never copy unsent text into the title exposed to paired clients.
            let id = Self::insert_thread(&tx, "", Local::now().timestamp_millis())?;
            if let Some((project, expected)) = project {
                projects::bind_new(&tx, id, project, expected)?;
            }
            id
        } else {
            if project.is_some() {
                return Err("请先在项目菜单中调整当前对话的归属。".into());
            }
            let id = self.host_id(thread, false)?;
            if self.ticket_for(id).is_some() && !draft.is_empty() {
                return Err("请等待本轮结束后再展开草稿。".into());
            }
            if let Some(reason) = self.quick_restriction(id)? {
                return Err(reason.into());
            }
            // An empty journal is valid. A nonempty one must still have a
            // public message ID for its actual last line.
            let _ = self.last_message_id(id)?;
            id
        };
        if !draft.is_empty() {
            changed_thread(tx.execute(
                "INSERT INTO drafts(thread,body) VALUES(?,?)
                 ON CONFLICT(thread) DO UPDATE SET body=excluded.body WHERE drafts.body=''",
                params![id, draft],
            ))?;
            let mask = mini_taints
                .cloned()
                .unwrap_or_else(taints::TaintSet::public)
                .to_mask();
            let mask_changed = tx
                .execute(
                    "INSERT INTO draft_taints(thread, mask) VALUES(?1, ?2)
                     ON CONFLICT(thread) DO UPDATE SET mask=excluded.mask",
                    params![id, mask],
                )
                .map_err(db_error)?;
            if mask_changed != 1 {
                return Err("未能保存展开草稿的来源分类。".into());
            }
            let persisted: Option<(String, Option<i64>)> = tx
                .query_row(
                    "SELECT d.body, t.mask FROM drafts d
                     LEFT JOIN draft_taints t ON t.thread = d.thread
                     WHERE d.thread=?",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(db_error)?;
            if persisted
                .as_ref()
                .is_none_or(|(b, m)| b != draft || *m != Some(mask))
            {
                return Err("展开草稿来源分类持久化校验失败。".into());
            }
        }
        if mini_taints.is_some() {
            quick_draft::clear(&tx)?;
        }
        tx.commit().map_err(db_error)?;
        self.commit_materialized_unresolved_clears(&materialized);
        Ok(id)
    }

    fn insert_thread(tx: &Connection, title: &str, now: i64) -> Result<i64> {
        tx.query_row(
            "INSERT INTO threads(title,updated) VALUES (?,?) RETURNING id",
            params![title, now],
            |r| r.get(0),
        )
        .map_err(db_error)
    }

    fn begin_for(
        &mut self,
        thread: i64,
        body: &str,
        retry: bool,
        submission: Submission<'_>,
        foreground: bool,
        replace_from: Option<i64>,
    ) -> Result<Request> {
        if self.runs.len() >= 8 || self.runs.iter().any(|r| r.thread == thread) {
            return Err("已有回复正在生成，请稍后重试".into());
        }
        self.ensure_pending_unresolved_clears_flushed()?;
        #[cfg(feature = "native-runtime")]
        if (retry || replace_from.is_some()) && self.is_stop_quarantined(thread) {
            return Err(
                "该对话在停止时未能持久化未确认副作用标记，已禁止重试或覆盖，请先修复存储并人工核对。"
                    .into(),
            );
        }
        #[cfg(feature = "native-runtime")]
        if thread != 0 && self.worker_parent(thread)?.is_some() {
            return Err("子任务记录仅供复核，请在父对话发起新任务。".into());
        }
        #[cfg(feature = "native-runtime")]
        if thread != 0 && (retry || replace_from.is_some()) {
            let floor = self.fleet_line_floor(thread)?;
            if floor>0 && (replace_from.is_some_and(|id|id<=floor) || retry &&
                !self.db.query_row("SELECT EXISTS(SELECT 1 FROM lines WHERE thread=? AND user=1 AND id>?)",
                    params![thread,floor],|r|r.get::<_,bool>(0)).map_err(db_error)?) {
                return Err("这条消息属于之前的任务，请在当前任务中重新提问。".into());
            }
        }
        // At most ten validated 512-byte filenames plus the display marker.
        // The wire request has a separate 128 KiB bound on the original text.
        let limit = 128 * 1024
            + if submission.attachment.is_some() {
                10 * 512 + 24
            } else {
                0
            };
        if body.trim().is_empty() || body.len() > limit {
            return Err("单条消息须在 128 KB 以内且不能为空".into());
        }
        let ticket = self.seq.checked_add(1).ok_or("请重启后继续")?;
        let title: String = body
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(30)
            .collect();
        let now = Local::now().timestamp_millis();
        if submission.public_research
            && (submission.attachment.is_some()
                || submission.desktop_web
                || submission.desktop_app
                || !submission.extra_taint.is_public()
                || replace_from.is_some())
        {
            return Err("含非公开资料的请求不能进入公开研究。".into());
        }
        #[cfg(feature = "native-runtime")]
        let (prefix, pack_taint) = if thread == 0 && !foreground {
            (None, taints::TaintSet::public())
        } else {
            (self.pack_prefix(thread)?, self.pack_taints(thread)?)
        };
        #[cfg(feature = "native-runtime")]
        if submission.public_research && prefix.is_some() {
            return Err("含专属模板的对话不能进入公开研究。".into());
        }
        let mut id = thread;
        let other;
        // Always load authoritative persisted lines & taints from SQLite so
        // mid-turn derived-read merges (e.g. `search_threads`) cannot be lost
        // via a stale `self.lines` cache (P0-B).
        let lines: &[Line] = if thread == 0 && !foreground {
            &[]
        } else {
            other = self.read_lines(thread)?;
            &other
        };
        let tx = self.db.transaction().map_err(db_error)?;
        let title_derived_from_turn = if id == 0 {
            !title.is_empty()
        } else {
            !title.is_empty()
                && tx
                    .query_row("SELECT title='' FROM threads WHERE id=?", [id], |r| {
                        r.get::<_, bool>(0)
                    })
                    .optional()
                    .map_err(db_error)?
                    .unwrap_or(false)
        };
        if id == 0 {
            id = Self::insert_thread(&tx, &title, now)?;
            #[cfg(feature = "native-runtime")]
            if let Some((project, expected)) = submission.project {
                projects::bind_new(&tx, id, project, expected)?;
            } else if foreground && let Some(project) = &self.draft_project {
                projects::bind_main_draft(&tx, id, project)?;
            }
            #[cfg(feature = "native-runtime")]
            if foreground && let Some(pack) = &self.draft_pack {
                tx.execute(
                    "INSERT INTO active_packs(thread,pack,snapshot) VALUES(?,?,?)",
                    params![id,pack["id"].as_str(),pack.to_string()],
                ).map_err(db_error)?;
            }
        } else if tx
            .execute(
                "UPDATE threads SET updated=?1,title=CASE WHEN title='' THEN ?3 ELSE title END WHERE id=?2 AND archived=0 AND NOT EXISTS (SELECT 1 FROM host_threads WHERE thread=?2 AND trashed IS NOT NULL)",
                params![now, id, title],
            )
            .map_err(db_error)?
            != 1
        {
            return Err("请先恢复已归档的对话".into());
        }
        if retry || replace_from.is_some() {
            let missing:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM host_files WHERE line=COALESCE(?1,(SELECT max(id) FROM lines WHERE user=1 AND thread=?2)))",
                params![replace_from,id],|r|r.get(0)).map_err(db_error)?;
            if missing {
                return Err("请重新附上原始文件后发送".into());
            }
        }
        #[cfg(feature = "native-runtime")]
        let mut purged_lines: Vec<i64> = Vec::new();
        let keep = if let Some(row) = replace_from {
            let count: usize = tx
                .query_row(
                    "SELECT count(*) FROM lines WHERE thread=? AND id<?",
                    params![id, row],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if count >= lines.len() || !lines[count].user {
                return Err("对话记录已变化".into());
            }
            // Panel edits and retries can address either side of a turn. Check
            // the paired assistant before deleting its desktop origin marker.
            if let Some(reply) = lines.get(count + 1) {
                reply.check_replay()?;
            }
            // Protect existing uncertain operations (including Sidepanel writes
            // and unresolved `operation_dispatched` side effects) from being
            // silently deleted by regeneration — shared replay predicate (P0-07).
            #[cfg(feature = "native-runtime")]
            {
                let has_uncertain: bool = tx
                    .query_row(
                        "SELECT EXISTS(
                            SELECT 1 FROM operation_uncertain u JOIN lines l ON l.id=u.line WHERE l.thread=?1 AND l.id>?2
                            UNION ALL
                            SELECT 1 FROM uncertain_lines ul JOIN lines l ON l.id=ul.line WHERE l.thread=?1 AND l.id>?2
                            UNION ALL
                            SELECT 1 FROM operation_dispatched d
                            JOIN native_operations o ON o.id = d.operation_id
                            JOIN lines l ON l.id = d.line
                            WHERE l.thread=?1 AND l.id>?2 AND d.side_effect=1
                              AND (o.outcome IS NULL OR o.outcome <> 'ok')
                            UNION ALL
                            SELECT 1 FROM lines l
                            WHERE l.thread=?1 AND l.id>?2
                              AND (l.state=?3 OR instr(l.state, ?3) > 0)
                         )",
                        params![id, row, diagnostics::OUTCOME_UNKNOWN_STOP],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
                if has_uncertain {
                    return Err(
                        "包含终态未确认的操作记录，为防止重复执行副作用已阻止覆盖，请人工检查页面后新建回复。"
                            .into(),
                    );
                }
            }
            // A later retry of an edited or pruned prompt must never run as a new instruction.
            tx.execute("INSERT OR IGNORE INTO retired_submissions(thread,submission)
                SELECT m.thread,m.submission FROM host_messages m JOIN lines l ON m.line=l.id
                WHERE m.thread=?1 AND (m.line>?2 OR (m.line=?2 AND l.body<>?3)) AND m.submission IS NOT NULL",params![id,row,body]).map_err(db_error)?;
            if lines[count].body != body || submission.client.is_some() {
                if let Some(next_sub) = submission.client {
                    // If an unchanged-text edit arrives with a brand-new regeneration request ID,
                    // retire any prior different submission on this line before storing the new one
                    // so same-text edited regenerations also correlate durably across reconnects (`R44-P1-04`).
                    if lines[count].body == body {
                        tx.execute(
                            "INSERT OR IGNORE INTO retired_submissions(thread,submission)
                             SELECT thread,submission FROM host_messages
                             WHERE line=?1 AND submission IS NOT NULL AND submission<>?2",
                            params![row, next_sub],
                        )
                        .map_err(db_error)?;
                    }
                    let retired: bool = tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM retired_submissions WHERE thread=?1 AND submission=?2)",
                            params![id, next_sub],
                            |r| r.get(0),
                        )
                        .map_err(db_error)?;
                    if retired {
                        return Err("submission_superseded".into());
                    }
                    let duplicate: bool = tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM host_messages WHERE thread=?1 AND submission=?2 AND line<>?3)",
                            params![id, next_sub, row],
                            |r| r.get(0),
                        )
                        .map_err(db_error)?;
                    if duplicate {
                        return Err("client_message_conflict".into());
                    }
                }
                if lines[count].body != body {
                    // Rotate `public_id` on edited regeneration AND durably store the new
                    // regeneration request identifier in `submission` (NULL when omitted)
                    // so clients reconcile acceptance authoritatively across reconnects (`R43-P1-04`).
                    tx.execute(
                        "UPDATE host_messages SET submission=?1,public_id=lower(hex(randomblob(16))) WHERE line=?2",
                        params![submission.client, row],
                    )
                    .map_err(db_error)?;
                } else {
                    tx.execute(
                        "UPDATE host_messages SET submission=?1 WHERE line=?2",
                        params![submission.client, row],
                    )
                    .map_err(db_error)?;
                }
            }
            #[cfg(feature = "native-runtime")]
            purged_lines.extend(lines.iter().filter(|l| l.id > row).map(|l| l.id));
            tx.execute(
                "DELETE FROM lines WHERE thread=? AND id>?",
                params![id, row],
            )
            .map_err(db_error)?;
            let changed = tx
                .execute(
                    "UPDATE lines SET body=? WHERE id=? AND thread=? AND user=1",
                    params![body, row, id],
                )
                .map_err(db_error)?;
            if changed != 1 {
                return Err("对话记录已变化".into());
            }
            count
        } else {
            lines.len()
        };
        let lines = &lines[..keep];
        // Keep completed turns intact and avoid sending failed or unfinished answers.
        #[cfg(feature = "native-runtime")]
        let history = host_threads::reviews::dialogue(&tx, id, lines)?;
        #[cfg(not(feature = "native-runtime"))]
        let history = lines;
        let pairs =
            Self::select_completed_history_pairs(&history, body.len(), submission.public_research)?;
        let mut prompt_taints = submission.extra_taint.clone();
        if let Some(user_row) = replace_from {
            // Preserve the original prompt's taint (including UnknownLegacy for
            // legacy rows lacking `line_taints`) during regeneration, unioned with
            // any newly attached context/files.
            let original = taints::read_line_taint(&tx, user_row)?;
            prompt_taints.union_with(&original);
        }
        if retry
            && let Some(prev_user) = lines.iter().rev().nth(1)
            && prev_user.user
        {
            // Preserve the retried user turn's authoritative taints (including
            // UnknownLegacy via `TaintSet::from_db` for legacy rows lacking `line_taints`)
            // BEFORE persisting any retry-derived thread title (`R60-F01`).
            prompt_taints.union_with(&prev_user.taints);
        }
        #[cfg(feature = "native-runtime")]
        prompt_taints.union_with(&pack_taint);
        if submission.attachment.is_some() || submission.desktop_app {
            prompt_taints.insert(taints::TaintClass::PrivateLocal);
        }
        if title_derived_from_turn {
            Store::merge_thread_title_taint(&tx, id, &prompt_taints)?;
        }
        let mut reply_taints = prompt_taints.clone();
        let mut messages = Vec::new();
        #[cfg(feature = "native-runtime")]
        if let Some(text) = prefix {
            messages.push(json!({"role":"system","content":text}));
        }
        for (user_line, assistant_line) in pairs.into_iter().rev() {
            reply_taints.union_with(&user_line.taints);
            reply_taints.union_with(&assistant_line.taints);
            messages.push(json!({"role":"user","content":user_line.body}));
            messages.push(json!({"role":"assistant","content":assistant_line.body}));
        }
        messages.push(json!({"role":"user","content":body}));
        let inserted_user_row: i64;
        if retry {
            if !lines.last().is_some_and(|l| !l.state.is_empty())
                || lines
                    .iter()
                    .rev()
                    .nth(1)
                    .is_none_or(|l| !l.user || l.body != body)
            {
                return Err("只能重试刚才失败或中断的消息".into());
            }
            let previous = lines.last().ok_or("对话记录已变化，无法重试")?;
            previous.check_replay()?;
            if submission.public_research
                && (!previous.public_query
                    || !prompt_taints.is_public()
                    || !previous.taints.is_public())
            {
                return Err("上次不是公开查询或包含非公开资料，未重新查证。".into());
            }
            if self.lines.last().map(|l| l.id) != Some(previous.id)
                || !tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM lines WHERE id=?2 AND thread=?1
                     AND id=(SELECT max(id) FROM lines WHERE thread=?1)
                     AND user=0 AND state NOT IN ('','live'))",
                        params![id, previous.id],
                        |r| r.get::<_, bool>(0),
                    )
                    .map_err(db_error)?
            {
                return Err("对话记录已变化，无法重试".into());
            }
            #[cfg(feature = "native-runtime")]
            {
                if self.stop_quarantined_threads.borrow().contains(&id) {
                    return Err(
                        "包含终态未确认的操作记录，为防止重复执行副作用已阻止重试，请人工检查页面后新建回复。"
                            .into(),
                    );
                }
                let has_uncertain: bool = tx
                    .query_row(
                        "SELECT EXISTS(
                            SELECT 1 FROM operation_uncertain u WHERE u.line=(SELECT max(id) FROM lines WHERE thread=?1 AND user=0)
                            UNION ALL
                            SELECT 1 FROM uncertain_lines ul WHERE ul.line=(SELECT max(id) FROM lines WHERE thread=?1 AND user=0)
                            UNION ALL
                            SELECT 1 FROM operation_dispatched d
                            JOIN native_operations o ON o.id=d.operation_id
                            WHERE d.line=(SELECT max(id) FROM lines WHERE thread=?1 AND user=0)
                              AND d.side_effect=1
                              AND (o.outcome IS NULL OR o.outcome <> 'ok')
                            UNION ALL
                            SELECT 1 FROM lines WHERE id=(SELECT max(id) FROM lines WHERE thread=?1 AND user=0) AND instr(state, ?2) > 0
                         )",
                        params![id, diagnostics::OUTCOME_UNKNOWN_STOP],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
                if has_uncertain {
                    return Err(
                        "包含终态未确认的操作记录，为防止重复执行副作用已阻止重试，请人工检查页面后新建回复。"
                            .into(),
                    );
                }
            }
            // Even a failure before the first token has a status, identity and
            // possibly a tool journal. Keep the pair, never consume the next draft.
            inserted_user_row = Self::append_prompt(&tx, id, body, None, None)?;
            taints::insert_line_taint(&tx, inserted_user_row, &prompt_taints)?;
        } else if let Some(user_row) = replace_from {
            inserted_user_row = user_row;
            taints::write_line_taint(&tx, user_row, &prompt_taints)?;
        } else {
            if foreground {
                tx.execute("DELETE FROM drafts WHERE thread=?", [thread])
                    .map_err(db_error)?;
                tx.execute("DELETE FROM draft_taints WHERE thread=?", [thread])
                    .map_err(db_error)?;
            }
            #[cfg(feature = "native-runtime")]
            if submission.consume_mini_draft {
                quick_draft::clear(&tx)?;
            }
            let user_row =
                Self::append_prompt(&tx, id, body, submission.client, submission.attachment)?;
            inserted_user_row = user_row;
            if submission.client.is_some() {
                tx.execute(
                    "INSERT OR REPLACE INTO host_submission_flags(line, private_flag) VALUES(?, ?)",
                    params![user_row, i64::from(submission.private_material)],
                )
                .map_err(db_error)?;
            }
            taints::insert_line_taint(&tx, user_row, &prompt_taints)?;
        }
        let row = Self::append_pending(&tx, id)?;
        taints::insert_line_taint(&tx, row, &reply_taints)?;
        // Persist the origin in the same transaction as the assistant line. A
        // stop or crash can precede the first tool request and its journal.
        if submission.desktop_app {
            tx.execute("INSERT INTO desktop_app_turns(line) VALUES(?)", [row])
                .map_err(db_error)?;
        }
        if submission.desktop_web {
            tx.execute("INSERT INTO desktop_web_turns(line) VALUES(?)", [row])
                .map_err(db_error)?;
            if submission.task_window {
                tx.execute(
                    "INSERT INTO desktop_task_window_turns(line) VALUES(?)",
                    [row],
                )
                .map_err(db_error)?;
            }
        }
        if submission.public_research {
            tx.execute("INSERT INTO public_query_turns(line) VALUES(?)", [row])
                .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)?;
        #[cfg(feature = "native-runtime")]
        {
            // Purge stale in-memory mirrors for any deleted/replaced lines AND the newly
            // allocated assistant `row` (`R14-P1-04`): SQLite `INTEGER PRIMARY KEY` can reuse
            // deleted row IDs, and a brand-new `append_pending` row has zero pre-existing ops!
            purged_lines.push(row);
            self.purge_in_memory_mirrors_for_lines(&purged_lines);
        }
        if foreground {
            #[cfg(feature = "native-runtime")]
            if thread == 0 {
                self.draft_pack = None;
                self.draft_project = None;
            }
            self.selected = id;
        }
        let effective_taints = reply_taints.clone();
        if id == self.selected {
            self.lines.truncate(keep);
            self.lines.push(Line {
                id: inserted_user_row,
                user: true,
                desktop_web: false,
                task_window: false,
                desktop_app: false,
                public_query: false,
                body: body.into(),
                state: String::new(),
                taints: prompt_taints,
            });
            self.lines.push(Line {
                id: row,
                user: false,
                desktop_web: submission.desktop_web,
                task_window: submission.task_window,
                desktop_app: submission.desktop_app,
                public_query: submission.public_research,
                body: String::new(),
                state: "live".into(),
                taints: reply_taints,
            });
        }
        Ok(self.activate(id, row, ticket, messages, effective_taints))
    }
    fn append_prompt(
        tx: &Connection,
        id: i64,
        body: &str,
        submission: Option<&str>,
        attachment: Option<&str>,
    ) -> Result<i64> {
        let line: i64 = tx
            .query_row(
                "INSERT INTO lines(thread,user,body,state) VALUES (?,1,?,'') RETURNING id",
                params![id, body],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if let Some(digest) = attachment {
            tx.execute(
                "INSERT INTO host_files(line,digest) VALUES (?,?)",
                params![line, digest],
            )
            .map_err(db_error)?;
        }
        if let Some(client) = submission {
            host_threads::identify(tx, line, client)?;
        }

        Ok(line)
    }
    fn append_pending(tx: &Connection, id: i64) -> Result<i64> {
        tx.query_row(
            "INSERT INTO lines(thread,user,body,state) VALUES (?,0,'','live') RETURNING id",
            [id],
            |r| r.get(0),
        )
        .map_err(db_error)
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn line_for_ticket(&self, ticket: u64) -> Option<i64> {
        self.runs
            .iter()
            .find(|r| r.ticket == ticket)
            .map(|r| r.row)
            .or_else(|| {
                self.recent_lines
                    .iter()
                    .rev()
                    .find(|(t, _)| *t == ticket)
                    .map(|(_, line)| *line)
            })
    }
    fn activate(
        &mut self,
        id: i64,
        row: i64,
        ticket: u64,
        messages: Vec<Value>,
        taints: taints::TaintSet,
    ) -> Request {
        self.seq = ticket;
        let cancel = Arc::new(AtomicBool::new(false));
        #[cfg(feature = "native-runtime")]
        let public_id = self.public_id(id).ok();
        #[cfg(feature = "native-runtime")]
        if id == self.selected && public_id.is_some() {
            self.selected_public_id = public_id.clone();
        }
        self.runs.push(Run {
            ticket,
            #[cfg(feature = "native-runtime")]
            desktop_surface: None,
            cancel: cancel.clone(),
            row,
            thread: id,
            #[cfg(feature = "native-runtime")]
            public_id,
            body: String::new(),
            #[cfg(feature = "native-runtime")]
            checkpointed_bytes: 0,
        });
        #[cfg(feature = "native-runtime")]
        {
            self.recent_lines.push_back((ticket, row));
            if self.recent_lines.len() > 64 {
                self.recent_lines.pop_front();
            }
        }
        Request {
            ticket,
            cancel,
            messages,
            taints,
            local_disclosure_approved: false,
        }
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn delta(&mut self, ticket: u64, chunk: &str) -> bool {
        let Some(run) = self
            .runs
            .iter_mut()
            .find(|r| revision::matches_revision(r.ticket, ticket))
        else {
            return false;
        };
        // Reject late chunks once cancellation has been signalled (`R16-P1-04`).
        if run.cancel.load(Ordering::Acquire) {
            return false;
        }
        run.body.push_str(chunk);
        if run.thread == self.selected
            && let Some(last) = self.lines.last_mut()
        {
            last.body.push_str(chunk);
            return true;
        }
        false
    }
    /// Append `chunk` iff `ticket` matches an uncancelled live run, returning
    /// `true` whenever accepted (even for background/sidepanel threads) so
    /// `Event::Chunk` never buffers cancelled tokens into `Host::token` (`R17-P2-04`).
    pub fn delta_active(&mut self, ticket: u64, chunk: &str) -> bool {
        let Some(run) = self
            .runs
            .iter_mut()
            .find(|r| revision::matches_revision(r.ticket, ticket))
        else {
            return false;
        };
        if run.cancel.load(Ordering::Acquire) {
            return false;
        }
        run.body.push_str(chunk);
        if run.thread == self.selected
            && let Some(last) = self.lines.last_mut()
        {
            last.body.push_str(chunk);
        }
        true
    }

    /// Save the visible prefixes together, leaving terminal state and side-effect
    /// reconciliation exclusively to finish/stop or startup recovery. Returns
    /// true only if a busy writer requires another attempt.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn checkpoint_replies(&mut self) -> Result<bool> {
        let pending = |run: &Run| {
            run.body.len() != run.checkpointed_bytes && !run.cancel.load(Ordering::Acquire)
        };
        if !self.runs.iter().any(pending) {
            return Ok(false);
        }
        let saved = self.with_nonblocking_busy_timeout(|store| {
            let tx = store.db.transaction()?;
            for run in &store.runs {
                if pending(run) {
                    tx.execute(
                        "UPDATE lines SET body=? WHERE id=? AND thread=? AND user=0 AND state='live'",
                        params![run.body, run.row, run.thread],
                    )?;
                }
            }
            tx.commit()
        });
        match saved {
            Ok(()) => {
                for run in &mut self.runs {
                    run.checkpointed_bytes = run.body.len();
                }
                Ok(false)
            }
            Err(e) if is_sqlite_busy_err(&e) => Ok(true),
            Err(e) => Err(db_error(e)),
        }
    }

    /// True only for the ticket that actually committed a response.
    pub fn finish(&mut self, ticket: u64, result: Result<()>) -> Result<bool> {
        #[cfg(feature = "native-runtime")]
        {
            self.finish_with_outcome(ticket, result)
                .map(|outcome| outcome.committed())
        }
        #[cfg(not(feature = "native-runtime"))]
        {
            self.finish_plain(ticket, result)
        }
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn finish_with_outcome(
        &mut self,
        ticket: u64,
        result: Result<()>,
    ) -> Result<FinishOutcome> {
        self.finish_inner(ticket, result, true)
            .map_err(|e| match e {
                NonblockingFinishError::Busy(m) | NonblockingFinishError::Fatal(m) => m,
            })
    }

    /// Non-blocking single-attempt terminal settlement (`R6-P1-05`):
    /// uses `busy_timeout(ZERO)` and on transient `SQLITE_BUSY`/`SQLITE_LOCKED` returns
    /// `Err(NonblockingFinishError::Busy(_))` WITHOUT discarding the active run from
    /// `self.runs` or falsely quarantining the thread!
    #[cfg(feature = "native-runtime")]
    pub(crate) fn try_finish_nonblocking_outcome(
        &mut self,
        ticket: u64,
        result: Result<()>,
    ) -> std::result::Result<FinishOutcome, NonblockingFinishError> {
        self.with_nonblocking_busy_timeout(|db| db.finish_inner(ticket, result, false))
    }

    #[cfg(feature = "native-runtime")]
    fn finish_inner(
        &mut self,
        ticket: u64,
        result: Result<()>,
        retire_on_busy: bool,
    ) -> std::result::Result<FinishOutcome, NonblockingFinishError> {
        #[cfg(test)]
        {
            let hook = self.before_finish_inner_hook.borrow_mut().take();
            if let Some(mut f) = hook {
                f();
            }
        }
        let Some((row, thread, cancelled, body)) = self
            .runs
            .iter()
            .find(|r| revision::matches_revision(r.ticket, ticket))
            .map(|r| {
                (
                    r.row,
                    r.thread,
                    r.cancel.load(Ordering::Acquire),
                    r.body.clone(),
                )
            })
        else {
            return Ok(FinishOutcome::NotActive);
        };
        // Never allow a cancelled run to commit a late `Ok(())` or ordinary non-uncertain
        // provider error when Stop/disconnect already won (`R16-P1-04`, `R17-P2-01`).
        let result = if cancelled
            && !result
                .as_ref()
                .is_err_and(|e| crate::host::is_uncertain_error_text(e))
        {
            Err("已停止生成".to_owned())
        } else {
            result
        };
        let mut state = match result {
            Ok(()) => String::new(),
            Err(e) if e.trim().is_empty() || e.trim() == "live" => "生成失败".to_owned(),
            Err(e) => e,
        };
        let retire_failed_finish = |store: &mut Self| {
            // ANY permanent SQLite failure during terminal finish (or exhausted contention
            // retries) MUST retire the ticket from `Store::runs` and quarantine the thread
            // so `Host::finished` removing `Host::live` can never permanently strand the
            // thread in `"llm"` (`R17-P1-07`, `R18-P1-04`).
            if let Some(run) = store.runs.iter().find(|r| r.ticket == ticket) {
                run.cancel.store(true, Ordering::Release);
            }
            store.quarantine_failed_stop(thread);
            store.discard_cancelled_ticket(ticket);
        };
        let deferred_entries: Vec<(i64, String, diagnostics::Outcome)> = self
            .pending_verified_settlements
            .borrow()
            .iter()
            .map(|(&id, (tool, out))| (id, tool.clone(), *out))
            .collect();
        let changed = {
            let mut flushed_for_line: Vec<i64> = Vec::new();
            let map_sql = |e: rusqlite::Error| {
                if is_sqlite_busy_err(&e) {
                    NonblockingFinishError::Busy(db_error(e))
                } else {
                    NonblockingFinishError::Fatal(db_error(e))
                }
            };
            let tx_res: std::result::Result<usize, NonblockingFinishError> = (|| {
                let tx = self
                    .db
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(map_sql)?;
                for (op_id, tool, outcome) in &deferred_entries {
                    let op_line: Option<i64> = tx
                        .query_row(
                            "SELECT line FROM native_operations WHERE id=?",
                            [op_id],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(map_sql)?;
                    if op_line == Some(row) {
                        Self::settle_verified_in(&tx, *op_id, tool, *outcome).map_err(|m| {
                            if m.contains("database is locked") || m.contains("database is busy") {
                                NonblockingFinishError::Busy(m)
                            } else {
                                NonblockingFinishError::Fatal(m)
                            }
                        })?;
                        flushed_for_line.push(*op_id);
                    }
                }
                if Self::ensure_dispatched_uncertainty_for_line_in(&tx, row).map_err(|m| {
                    if m.contains("database is locked") || m.contains("database is busy") {
                        NonblockingFinishError::Busy(m)
                    } else {
                        NonblockingFinishError::Fatal(m)
                    }
                })? {
                    state = diagnostics::OUTCOME_UNKNOWN_STOP.to_owned();
                }
                let n = tx
                    .execute(
                        "UPDATE lines SET body=?,state=? WHERE id=? AND thread=? AND state='live'",
                        params![body, state, row, thread],
                    )
                    .map_err(map_sql)?;
                if n != 1 {
                    let still_live: bool = tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM lines WHERE id=? AND thread=? AND state='live')",
                            params![row, thread],
                            |r| r.get(0),
                        )
                        .map_err(map_sql)?;
                    if still_live {
                        return Err(NonblockingFinishError::Fatal(
                            "回复终态写入未生效，已保留待确认状态。".into(),
                        ));
                    }
                    return Ok(0);
                }
                tx.commit().map_err(map_sql)?;
                Ok(1)
            })();
            match tx_res {
                Ok(1) => {
                    {
                        let mut deferred = self.pending_verified_settlements.borrow_mut();
                        let mut reconciled_nd = self.deferred_not_dispatched_committed.borrow_mut();
                        for op_id in flushed_for_line {
                            self.clear_dispatched_side_effect_in_memory(op_id);
                            if let Some((_, diagnostics::Outcome::NotDispatched)) =
                                deferred.remove(&op_id)
                            {
                                reconciled_nd.push(op_id);
                            }
                        }
                    }
                    self.flush_deferred_verified_settlements();
                    1
                }
                Ok(n) => n,
                Err(NonblockingFinishError::Busy(msg)) if !retire_on_busy => {
                    // Retain the active run & avoid premature quarantine so off-thread retry
                    // can persist the durable terminal row once the lock releases (`R6-P1-05`)!
                    return Err(NonblockingFinishError::Busy(msg));
                }
                Err(err) => {
                    retire_failed_finish(self);
                    return Err(err);
                }
            }
        };
        if changed != 1 {
            if let Some(run) = self.runs.iter().find(|r| r.ticket == ticket) {
                run.cancel.store(true, Ordering::Release);
            }
            self.runs.retain(|r| r.ticket != ticket);
            if self.selected == thread {
                self.lines.clear();
                self.select(thread).map_err(NonblockingFinishError::Fatal)?;
            }
            return Err(NonblockingFinishError::Fatal(
                "对话内容已变化，回复未保存，请重新打开对话".into(),
            ));
        }
        let committed_outcome = if state.is_empty() {
            FinishOutcome::CommittedOk(body)
        } else if state == "已停止生成" {
            FinishOutcome::CommittedStopped
        } else if state == diagnostics::OUTCOME_UNKNOWN_STOP {
            FinishOutcome::CommittedOutcomeUnknown
        } else {
            FinishOutcome::CommittedError(state.clone())
        };
        if thread == self.selected
            && let Some(last) = self.lines.last_mut()
        {
            last.state = state;
            if let Ok(fresh_taints) = taints::read_line_taint(&self.db, row) {
                last.taints = fresh_taints;
            }
        }
        self.runs.retain(|r| r.ticket != ticket);
        // Re-evaluate temporary Stop quarantine on successor completion (`R12-P1-06`):
        // if an earlier turn's late `NotDispatched` cleared durable uncertainty while
        // this successor turn was `'live'`, clear quarantine now that zero live lines remain!
        if self.is_stop_quarantined(thread)
            && self.try_clear_stop_quarantine_for_thread(thread).is_err()
        {
            self.pending_quarantine_rechecks.borrow_mut().insert(thread);
        }
        Ok(committed_outcome)
    }

    #[cfg(not(feature = "native-runtime"))]
    fn finish_plain(&mut self, ticket: u64, result: Result<()>) -> Result<bool> {
        let Some((row, thread, cancelled, body)) = self
            .runs
            .iter()
            .find(|r| revision::matches_revision(r.ticket, ticket))
            .map(|r| {
                (
                    r.row,
                    r.thread,
                    r.cancel.load(Ordering::Acquire),
                    r.body.clone(),
                )
            })
        else {
            return Ok(false);
        };
        let result = if result.is_ok() && cancelled {
            Err("已停止生成".to_owned())
        } else {
            result
        };
        let state = match result {
            Ok(()) => String::new(),
            Err(e) if e.trim().is_empty() || e.trim() == "live" => "生成失败".to_owned(),
            Err(e) => e,
        };
        let retire_failed_finish = |store: &mut Self| {
            if let Some(run) = store.runs.iter().find(|r| r.ticket == ticket) {
                run.cancel.store(true, Ordering::Release);
            }
            store.runs.retain(|r| r.ticket != ticket);
        };
        let changed = {
            let tx_res: Result<usize> = (|| {
                let tx = self
                    .db
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(db_error)?;
                let n = tx
                    .execute(
                        "UPDATE lines SET body=?,state=? WHERE id=? AND thread=? AND state='live'",
                        params![body, state, row, thread],
                    )
                    .map_err(db_error)?;
                if n != 1 {
                    let still_live: bool = tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM lines WHERE id=? AND thread=? AND state='live')",
                            params![row, thread],
                            |r| r.get(0),
                        )
                        .map_err(db_error)?;
                    if still_live {
                        return Err("回复终态写入未生效，已保留待确认状态。".into());
                    }
                    return Ok(0);
                }
                tx.commit().map_err(db_error)?;
                Ok(1)
            })();
            match tx_res {
                Ok(n) => n,
                Err(err) => {
                    retire_failed_finish(self);
                    return Err(err);
                }
            }
        };
        if changed != 1 {
            if let Some(run) = self.runs.iter().find(|r| r.ticket == ticket) {
                run.cancel.store(true, Ordering::Release);
            }
            self.runs.retain(|r| r.ticket != ticket);
            if self.selected == thread {
                self.lines.clear();
                self.select(thread)?;
            }
            return Err("对话内容已变化，回复未保存，请重新打开对话".into());
        }
        if thread == self.selected
            && let Some(last) = self.lines.last_mut()
        {
            last.state = state;
            if let Ok(fresh_taints) = taints::read_line_taint(&self.db, row) {
                last.taints = fresh_taints;
            }
        }
        self.runs.retain(|r| r.ticket != ticket);
        Ok(true)
    }
    pub fn stop(&mut self) -> Result<()> {
        let ids: Vec<_> = self.runs.iter().map(|r| r.thread).collect();
        let mut result = Ok(());
        for id in ids {
            if let Err(e) = self.stop_thread(id) {
                result = Err(e);
            }
        }
        // Unconditionally flush deferred settlements and unsent outbound audit
        // cleanups during shutdown/Drop even when no live runs remain (`R31-P2-01`).
        #[cfg(feature = "native-runtime")]
        self.flush_deferred_verified_settlements();
        result
    }
    pub fn signal_stop_all(&self) {
        for run in &self.runs {
            run.cancel.store(true, Ordering::Release);
        }
    }
    #[cfg(feature = "native-runtime")]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn signal_stop(&self, thread: i64) {
        if let Some(run) = self.runs.iter().find(|r| r.thread == thread) {
            run.cancel.store(true, Ordering::Release);
        }
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn signal_stop_ticket(&self, ticket: u64) {
        if let Some(run) = self.runs.iter().find(|r| r.ticket == ticket) {
            run.cancel.store(true, Ordering::Release);
        }
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn active_ticket_threads(&self) -> Vec<(u64, i64)> {
        self.runs.iter().map(|r| (r.ticket, r.thread)).collect()
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn bind_desktop_surface(&mut self, ticket: u64, surface: diagnostics::EntrySurface) {
        if let Some(run) = self.runs.iter_mut().find(|r| r.ticket == ticket) {
            run.desktop_surface = Some(surface);
        }
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn desktop_surface(&self, ticket: u64) -> Option<diagnostics::EntrySurface> {
        self.runs
            .iter()
            .find(|r| r.ticket == ticket)?
            .desktop_surface
    }
    /// Pure in-memory lookup of an active run's cached `public_id` (ZERO SQLite I/O — `R9-P1-01`).
    #[cfg(feature = "native-runtime")]
    pub(crate) fn run_public_id(&self, ticket: u64) -> Option<&str> {
        self.runs
            .iter()
            .find(|r| r.ticket == ticket)
            .and_then(|r| r.public_id.as_deref())
    }
    /// Pure in-memory lookup of `(ticket, thread_row)` by `public_id` (ZERO SQLite I/O — `R9-P1-01`).
    #[cfg(feature = "native-runtime")]
    pub(crate) fn run_ticket_for_public_id(&self, public_id: &str) -> Option<(u64, i64)> {
        self.runs
            .iter()
            .find(|r| r.public_id.as_deref() == Some(public_id))
            .map(|r| (r.ticket, r.thread))
    }
    /// Pure in-memory lookup of `thread_row` by active `ticket` (ZERO SQLite I/O — `R9-P1-01`).
    #[cfg(feature = "native-runtime")]
    pub(crate) fn run_thread_for_ticket(&self, ticket: u64) -> Option<i64> {
        self.runs
            .iter()
            .find(|r| r.ticket == ticket)
            .map(|r| r.thread)
    }

    /// Pure in-memory lookup of assistant message row ID (`messages.id`) by active `ticket`
    /// so inline evidence attaches strictly to its originating assistant turn (`P1-02`).
    #[cfg(feature = "native-runtime")]
    pub(crate) fn run_row_for_ticket(&self, ticket: u64) -> Option<i64> {
        self.runs.iter().find(|r| r.ticket == ticket).map(|r| r.row)
    }
    // A failed SQLite update must not let a late Done event save success
    // after the host revoked a tool. Startup repairs remaining live markers.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn discard_cancelled_ticket(&mut self, ticket: u64) {
        let Some(at) = self
            .runs
            .iter()
            .position(|run| run.ticket == ticket && run.cancel.load(Ordering::Acquire))
        else {
            return;
        };
        let run = self.runs.remove(at);
        if self.selected == run.thread
            && let Some(last) = self.lines.last_mut().filter(|l| l.state == "live")
        {
            last.state = UNSAVED_STOP.into();
        }
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn is_ticket_cancelled(&self, ticket: u64) -> bool {
        self.runs
            .iter()
            .find(|r| revision::matches_revision(r.ticket, ticket))
            .is_some_and(|r| r.cancel.load(Ordering::Acquire))
    }
    /// Full failed-finish retirement sequence shared by `Store::finish` and
    /// exhausted `DoneRetry` / `StopTaskReconcile` paths (`R7-P1-06`): sets
    /// `cancel = true` even for uncancelled runs, quarantines the thread, and
    /// removes the run from `Store::runs` so nothing is stranded.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn retire_failed_finish_ticket(&mut self, ticket: u64) {
        let Some(thread) = self
            .runs
            .iter()
            .find(|r| revision::matches_revision(r.ticket, ticket))
            .map(|r| {
                r.cancel.store(true, Ordering::Release);
                r.thread
            })
        else {
            return;
        };
        self.quarantine_failed_stop(thread);
        self.discard_cancelled_ticket(ticket);
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn record_op_extra_taints(&self, op_id: i64, taints: &taints::TaintSet) {
        if op_id <= 0 || taints.is_public() {
            return;
        }
        let mut map = self.op_extra_taints.borrow_mut();
        map.entry(op_id)
            .and_modify(|existing| existing.union_with(taints))
            .or_insert_with(|| taints.clone());
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn take_op_extra_taints(&self, op_id: i64) -> Option<taints::TaintSet> {
        if op_id <= 0 {
            return None;
        }
        self.op_extra_taints.borrow_mut().remove(&op_id)
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn signal_cancel_in_memory(&self, ticket: u64) {
        if let Some(run) = self.runs.iter().find(|r| r.ticket == ticket) {
            run.cancel.store(true, Ordering::Release);
        }
    }
    /// Run a short SQLite reconciliation probe with `busy_timeout = 0` so GPUI callbacks
    /// never stall for rusqlite's 5,000 ms default busy timeout under lock contention
    /// (`R5-P1-03`), then restore the default 5s timeout immediately.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn with_nonblocking_busy_timeout<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let prev = self.nonblocking_depth.get();
        self.nonblocking_depth.set(prev.saturating_add(1));
        if prev == 0 {
            let _ = self.db.busy_timeout(std::time::Duration::ZERO);
        }
        let out = f(self);
        let next = self.nonblocking_depth.get().saturating_sub(1);
        self.nonblocking_depth.set(next);
        if next == 0 {
            let _ = self.db.busy_timeout(std::time::Duration::from_secs(5));
        }
        out
    }
    /// Read-only nonblocking SQLite helper (`R10-P1-01`, `R10-P1-04`, `R11-P1-07`): reentrant
    /// `busy_timeout = 0` via `&self` so nested render/ownership/stop queries never restore 5s
    /// prematurely or stall GPUI under `BEGIN EXCLUSIVE`.
    pub(crate) fn with_nonblocking_busy_timeout_ref<T>(&self, f: impl FnOnce(&Self) -> T) -> T {
        let prev = self.nonblocking_depth.get();
        self.nonblocking_depth.set(prev.saturating_add(1));
        if prev == 0 {
            let _ = self.db.busy_timeout(std::time::Duration::ZERO);
        }
        let out = f(self);
        let next = self.nonblocking_depth.get().saturating_sub(1);
        self.nonblocking_depth.set(next);
        if next == 0 {
            let _ = self.db.busy_timeout(std::time::Duration::from_secs(5));
        }
        out
    }
    /// Non-blocking probe checking whether another SQLite connection currently holds an
    /// exclusive/write lock (`R19-P2-03`): returns `true` immediately without stalling GPUI.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn is_write_busy_nonblocking(&self) -> bool {
        self.with_nonblocking_busy_timeout_ref(|db| {
            match rusqlite::Transaction::new_unchecked(
                &db.db,
                rusqlite::TransactionBehavior::Immediate,
            ) {
                Ok(tx) => {
                    let _ = tx.rollback();
                    false
                }
                Err(err) => {
                    let msg = err.to_string();
                    msg.contains("database is locked") || msg.contains("database is busy")
                }
            }
        })
    }
    /// Queue a durable terminal repair when a GPUI stop hits transient `SQLITE_BUSY` (`R10-P1-05`):
    /// immediately signals cancellation, retires the ticket from `Store::runs`, and temporarily
    /// quarantines the thread until `flush_pending_terminal_repairs` commits the true terminal
    /// state (`"已停止生成"` vs `OUTCOME_UNKNOWN_STOP`) once SQLite unlocks.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn queue_terminal_repair_for_busy_stop(
        &mut self,
        ticket: u64,
        coordinator_task_id: Option<String>,
        expected_loop_gen: Option<u64>,
    ) {
        self.queue_terminal_repair_with_state(
            ticket,
            "已停止生成",
            coordinator_task_id,
            expected_loop_gen,
        );
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn queue_terminal_repair_with_state(
        &mut self,
        ticket: u64,
        state: &str,
        coordinator_task_id: Option<String>,
        expected_loop_gen: Option<u64>,
    ) {
        let Some(pos) = self
            .runs
            .iter()
            .position(|r| revision::matches_revision(r.ticket, ticket))
        else {
            return;
        };
        let run = &self.runs[pos];
        run.cancel.store(true, Ordering::Release);
        let repair = PendingTerminalRepair {
            ticket,
            thread: run.thread,
            line: run.row,
            body: run.body.clone(),
            state: state.to_owned(),
            public_id: run.public_id.clone(),
            coordinator_task_id,
            expected_loop_gen,
        };
        let thread = repair.thread;
        self.quarantine_failed_stop(thread);
        self.discard_cancelled_ticket(ticket);
        let mut q = self.pending_terminal_repairs.borrow_mut();
        if !q.iter().any(|r| r.ticket == ticket) {
            q.push_back(repair);
        }
    }
    /// Snapshot a `PendingTerminalRepair` BEFORE a blocking `stop_thread` discards the run
    /// from `self.runs` on Busy (`R12-P1-07`).
    #[cfg(feature = "native-runtime")]
    pub(crate) fn snapshot_terminal_repair_for_busy_stop(
        &self,
        ticket: u64,
        coordinator_task_id: Option<String>,
        expected_loop_gen: Option<u64>,
    ) -> Option<PendingTerminalRepair> {
        let run = self
            .runs
            .iter()
            .find(|r| revision::matches_revision(r.ticket, ticket))?;
        Some(PendingTerminalRepair {
            ticket,
            thread: run.thread,
            line: run.row,
            body: run.body.clone(),
            state: "已停止生成".to_owned(),
            public_id: run.public_id.clone(),
            coordinator_task_id,
            expected_loop_gen,
        })
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn push_pending_terminal_repair(&self, repair: PendingTerminalRepair) {
        self.quarantine_failed_stop(repair.thread);
        let mut q = self.pending_terminal_repairs.borrow_mut();
        if !q.iter().any(|r| r.ticket == repair.ticket) {
            q.push_back(repair);
        }
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn has_pending_quarantine_rechecks(&self) -> bool {
        !self.pending_quarantine_rechecks.borrow().is_empty()
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn flush_pending_quarantine_rechecks(&self) {
        let threads: Vec<i64> = self
            .pending_quarantine_rechecks
            .borrow()
            .iter()
            .copied()
            .collect();
        for thread_id in threads {
            if self.try_clear_stop_quarantine_for_thread(thread_id).is_ok() {
                self.pending_quarantine_rechecks
                    .borrow_mut()
                    .remove(&thread_id);
            }
        }
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn has_pending_terminal_repairs(&self) -> bool {
        !self.pending_terminal_repairs.borrow().is_empty()
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn note_dispatched_side_effect_in_memory(&self, line: i64, op_id: i64) {
        self.dispatched_side_effect_ops
            .borrow_mut()
            .entry(line)
            .or_default()
            .insert(op_id);
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn clear_dispatched_side_effect_in_memory(&self, op_id: i64) {
        let mut map = self.dispatched_side_effect_ops.borrow_mut();
        map.retain(|_, ops| {
            ops.remove(&op_id);
            !ops.is_empty()
        });
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn note_uncertain_line_in_memory(&self, line: i64) {
        self.uncertain_lines_in_memory.borrow_mut().insert(line);
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn clear_uncertain_line_in_memory(&self, line: i64) {
        self.uncertain_lines_in_memory.borrow_mut().remove(&line);
    }
    /// Purge all in-memory dispatched/uncertain mirrors (and stale pending verified
    /// settlements attached to those purged ops) for deleted or newly allocated assistant
    /// line IDs (`R14-P1-04`) so recycled SQLite `INTEGER PRIMARY KEY` line IDs can NEVER
    /// contaminate unrelated successor tasks!
    #[cfg(feature = "native-runtime")]
    pub(crate) fn purge_in_memory_mirrors_for_lines(&self, lines: &[i64]) {
        if lines.is_empty() {
            return;
        }
        let mut dispatched = self.dispatched_side_effect_ops.borrow_mut();
        let mut uncertain = self.uncertain_lines_in_memory.borrow_mut();
        let mut deferred = self.pending_verified_settlements.borrow_mut();
        for &line in lines {
            uncertain.remove(&line);
            if let Some(ops) = dispatched.remove(&line) {
                for op_id in ops {
                    deferred.remove(&op_id);
                }
            }
        }
    }
    /// Pure in-memory uncertainty check for `line_id` (`R13-P1-03`, `R13-P1-04`):
    /// returns `true` if the line has a recorded uncertain disposition OR any
    /// dispatched side-effect operation lacking a verified safe pending settlement
    /// (`Ok` / `NotDispatched` / `Denied` / `ConfirmedRejected`).
    #[cfg(feature = "native-runtime")]
    pub(crate) fn has_dispatched_or_uncertain_in_memory(&self, line_id: i64) -> bool {
        if self.uncertain_lines_in_memory.borrow().contains(&line_id) {
            return true;
        }
        let deferred = self.pending_verified_settlements.borrow();
        self.dispatched_side_effect_ops
            .borrow()
            .get(&line_id)
            .is_some_and(|ops| {
                ops.iter().any(|op_id| {
                    !matches!(
                        deferred.get(op_id).map(|(_, out)| *out),
                        Some(
                            diagnostics::Outcome::Ok
                                | diagnostics::Outcome::NotDispatched
                                | diagnostics::Outcome::Denied
                                | diagnostics::Outcome::ConfirmedRejected,
                        )
                    )
                })
            })
    }
    /// Nonblocking check for any dispatched or uncertain side-effect operation on `line_id`
    /// (`R11-P1-01`, `R13-P1-03`): checks the pure in-memory mirror first (excluding verified
    /// safe pending settlements so deferred `close_tab` receipts never cause false `OutcomeUnknown`),
    /// then probes SQLite with `busy_timeout = 0`.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn has_dispatched_or_uncertain_for_line_nonblocking(&self, line_id: i64) -> bool {
        if self.has_dispatched_or_uncertain_in_memory(line_id) {
            return true;
        }
        self.with_nonblocking_busy_timeout_ref(|db| {
            db.has_uncertain_operation(line_id).unwrap_or(false)
        })
    }
    /// Flush queued terminal stop repairs atomically inside ONE `BEGIN IMMEDIATE` transaction
    /// per repair (`R10-P1-05`), committing `"已停止生成"` and clearing temporary stop quarantine
    /// when zero dispatched/unknown operations exist (or `OUTCOME_UNKNOWN_STOP` when genuine
    /// uncertainty exists). Returns `(repair, uncertain)` for each committed repair.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn flush_pending_terminal_repairs(&mut self) -> Vec<(PendingTerminalRepair, bool)> {
        let mut completed = Vec::new();
        loop {
            let next = self.pending_terminal_repairs.borrow_mut().pop_front();
            let Some(repair) = next else {
                break;
            };
            let deferred_entries: Vec<(i64, String, diagnostics::Outcome)> = self
                .pending_verified_settlements
                .borrow()
                .iter()
                .map(|(&id, (tool, out))| (id, tool.clone(), *out))
                .collect();
            let mut flushed_for_line: Vec<i64> = Vec::new();
            let tx_res: std::result::Result<(String, bool, bool), NonblockingFinishError> =
                (|| {
                    let map_sql = |e: rusqlite::Error| {
                        if is_sqlite_busy_err(&e) {
                            NonblockingFinishError::Busy(db_error(e))
                        } else {
                            NonblockingFinishError::Fatal(db_error(e))
                        }
                    };
                    let tx = self
                        .db
                        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                        .map_err(map_sql)?;
                    // Verify immutable `(repair.line, repair.thread)` ownership INSIDE the
                    // transaction BEFORE touching ANY operations on `repair.line` (`R15-P1-02`):
                    // `threads.id` is `AUTOINCREMENT` (never reused), so if the original
                    // conversation was deleted (even if `repair.line` was later recycled by
                    // another conversation), we MUST abort cleanly without touching Task B's ops!
                    let owned_state: Option<String> = tx
                        .query_row(
                            "SELECT state FROM lines WHERE id=?1 AND thread=?2",
                            params![repair.line, repair.thread],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(map_sql)?;
                    let Some(current_state) = owned_state else {
                        return Ok((String::new(), false, false));
                    };
                    if current_state != "live" {
                        return Ok((
                            current_state.clone(),
                            current_state.contains(diagnostics::OUTCOME_UNKNOWN_STOP),
                            false,
                        ));
                    }
                    for (op_id, tool, outcome) in &deferred_entries {
                        let op_line: Option<i64> = tx
                            .query_row(
                                "SELECT line FROM native_operations WHERE id=?",
                                [op_id],
                                |r| r.get(0),
                            )
                            .optional()
                            .map_err(map_sql)?;
                        if op_line == Some(repair.line) {
                            Self::settle_verified_in(&tx, *op_id, tool, *outcome).map_err(|m| {
                                if m.contains("database is locked")
                                    || m.contains("database is busy")
                                {
                                    NonblockingFinishError::Busy(m)
                                } else {
                                    NonblockingFinishError::Fatal(m)
                                }
                            })?;
                            flushed_for_line.push(*op_id);
                        }
                    }
                    let uncertain = Self::ensure_dispatched_uncertainty_for_line_in(
                        &tx,
                        repair.line,
                    )
                    .map_err(|m| {
                        if m.contains("database is locked") || m.contains("database is busy") {
                            NonblockingFinishError::Busy(m)
                        } else {
                            NonblockingFinishError::Fatal(m)
                        }
                    })?;
                    let final_state = if uncertain {
                        diagnostics::OUTCOME_UNKNOWN_STOP.to_owned()
                    } else {
                        repair.state.clone()
                    };
                    let changed = tx
                    .execute(
                        "UPDATE lines SET body=?,state=? WHERE id=? AND thread=? AND state='live'",
                        params![repair.body, final_state, repair.line, repair.thread],
                    )
                    .map_err(map_sql)?;
                    // Verify affected row count (`R11-P2-02`): if `changed == 0`, confirm the row is
                    // no longer `'live'` in SQLite; never clear quarantine if a `'live'` row survived!
                    if changed == 0 {
                        let current_state: Option<String> = tx
                            .query_row(
                                "SELECT state FROM lines WHERE id=? AND thread=?",
                                params![repair.line, repair.thread],
                                |r| r.get(0),
                            )
                            .optional()
                            .map_err(map_sql)?;
                        if current_state.as_deref() == Some("live") {
                            return Err(NonblockingFinishError::Fatal(
                                "停止状态写入未生效，该对话仍被安全隔离。".into(),
                            ));
                        }
                    }
                    tx.commit().map_err(map_sql)?;
                    Ok((final_state, uncertain, changed > 0))
                })();
            match tx_res {
                Ok((final_state, uncertain, wrote_row)) => {
                    {
                        let mut deferred = self.pending_verified_settlements.borrow_mut();
                        let mut reconciled_nd = self.deferred_not_dispatched_committed.borrow_mut();
                        for op_id in flushed_for_line {
                            self.clear_dispatched_side_effect_in_memory(op_id);
                            if let Some((_, diagnostics::Outcome::NotDispatched)) =
                                deferred.remove(&op_id)
                            {
                                reconciled_nd.push(op_id);
                            }
                        }
                    }
                    // Update BOTH `body` and `state` on the visible line (`R11-P2-03`) so a
                    // background conversation selected during pending repair immediately shows
                    // its buffered response text once repaired!
                    if repair.thread == self.selected
                        && let Some(line) = self.lines.iter_mut().find(|l| l.id == repair.line)
                    {
                        if wrote_row {
                            line.body = repair.body.clone();
                        }
                        line.state = final_state;
                    }
                    // Clear temporary failed-stop quarantine ONLY when zero live lines, zero
                    // uncertain operations, and zero pending repairs remain on this thread
                    // (`R12-P1-06`).
                    if !uncertain
                        && self
                            .try_clear_stop_quarantine_for_thread(repair.thread)
                            .is_err()
                    {
                        self.pending_quarantine_rechecks
                            .borrow_mut()
                            .insert(repair.thread);
                    }
                    completed.push((repair, uncertain));
                }
                Err(NonblockingFinishError::Busy(_)) => {
                    self.pending_terminal_repairs
                        .borrow_mut()
                        .push_front(repair);
                    break;
                }
                Err(NonblockingFinishError::Fatal(_)) => {
                    // Permanent SQLite error: keep quarantine active so retry stays blocked,
                    // and retire the repair's ticket so `Host::op_ledger` reclaims its entry (`R17-P2-02`).
                    self.retired_repair_tickets.borrow_mut().push(repair.ticket);
                }
            }
        }
        completed
    }
    /// Non-blocking single-attempt `stop_thread` for UI-initiated Stop & Destroy
    /// reconciliation (`R5-P1-03`).
    #[cfg(all(test, feature = "native-runtime"))]
    #[allow(dead_code)]
    pub(crate) fn try_stop_thread_nonblocking(&mut self, thread: i64) -> Result<bool> {
        let Some(run) = self.runs.iter().find(|r| r.thread == thread) else {
            return Ok(false);
        };
        let ticket = run.ticket;
        run.cancel.store(true, Ordering::Release);
        self.with_nonblocking_busy_timeout(|db| db.finish(ticket, Err("已停止生成".into())))
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn savepoint(&self, name: &'static str) -> Result<Savepoint<'_>> {
        if self.preflight_quarantined.get() {
            return Err("本机事务连接已被隔离，请重启应用。".into());
        }
        Savepoint::new(&self.db, name, self.in_preflight.get())
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn begin_preflight(&self) -> Result<PreflightGuard<'_>> {
        if self.preflight_quarantined.get() {
            return Err("本机预检连接已被隔离，请重启应用。".into());
        }
        if !self.db.is_autocommit() {
            return Err("本机数据库存在未结束事务，已拒绝预检。".into());
        }
        self.preflight_cancelled_threads.borrow_mut().clear();
        self.preflight_spawned_threads.borrow_mut().clear();
        self.db
            .execute_batch("SAVEPOINT preflight_batch;")
            .map_err(db_error)?;
        if self.db.is_autocommit() {
            return Err("无法建立预检事务保存点，已拒绝预检。".into());
        }
        self.in_preflight.set(true);
        Ok(PreflightGuard {
            store: self,
            rolled_back: false,
        })
    }
    #[cfg(all(test, feature = "native-runtime"))]
    pub(crate) fn is_autocommit_for_test(&self) -> bool {
        self.db.is_autocommit()
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn is_ticket_active_and_uncancelled(&self, ticket: u64) -> bool {
        self.runs
            .iter()
            .any(|r| r.ticket == ticket && !r.cancel.load(Ordering::Acquire))
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn is_thread_running(&self, thread: i64) -> bool {
        if self.preflight_cancelled_threads.borrow().contains(&thread) {
            return false;
        }
        self.ticket_for(thread).is_some()
            || self.preflight_spawned_threads.borrow().contains(&thread)
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn effective_run_count(&self) -> usize {
        let cancelled_active = self
            .preflight_cancelled_threads
            .borrow()
            .iter()
            .filter(|&&t| self.ticket_for(t).is_some())
            .count();
        self.runs
            .len()
            .saturating_sub(cancelled_active)
            .saturating_add(self.preflight_spawned_threads.borrow().len())
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn mark_preflight_worker_cancelled(&self, child: i64) -> Result<()> {
        self.preflight_cancelled_threads.borrow_mut().insert(child);
        self.preflight_spawned_threads.borrow_mut().remove(&child);
        self.db
            .execute(
                "UPDATE lines SET state='已停止生成' WHERE thread=? AND state='live'",
                [child],
            )
            .map_err(db_error)?;
        Ok(())
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn mark_preflight_worker_spawned(&self, child: i64) {
        self.preflight_cancelled_threads.borrow_mut().remove(&child);
        self.preflight_spawned_threads.borrow_mut().insert(child);
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn quarantine_failed_stop(&self, thread: i64) {
        self.stop_quarantined_threads.borrow_mut().insert(thread);
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn is_stop_quarantined(&self, thread: i64) -> bool {
        self.stop_quarantined_threads.borrow().contains(&thread)
    }
    pub fn stop_thread(&mut self, thread: i64) -> Result<bool> {
        #[cfg(feature = "native-runtime")]
        {
            self.stop_thread_with_outcome(thread)
                .map(|outcome| outcome.committed())
        }
        #[cfg(not(feature = "native-runtime"))]
        {
            if let Some(run) = self.runs.iter().find(|r| r.thread == thread) {
                let ticket = run.ticket;
                run.cancel.store(true, Ordering::Release);
                let res = self.finish(ticket, Err("已停止生成".into()));
                if res.is_err() {
                    self.runs.retain(|r| r.ticket != ticket);
                }
                res
            } else {
                Ok(false)
            }
        }
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn stop_thread_with_outcome(&mut self, thread: i64) -> Result<FinishOutcome> {
        if let Some(run) = self.runs.iter().find(|r| r.thread == thread) {
            let ticket = run.ticket;
            let row = run.row;
            run.cancel.store(true, Ordering::Release);
            // Delegate deferred-settlement flush, dispatched-uncertainty promotion,
            // and terminal line commit to `finish()`'s single atomic `BEGIN IMMEDIATE`
            // transaction so an overlapping SQLite write lock can never freeze a
            // stale `OUTCOME_UNKNOWN_STOP` on an already-verified operation (`R24-P2-04`).
            let res = self.finish_with_outcome(ticket, Err("已停止生成".into()));
            if res.is_err() {
                if self.has_uncertain_operation(row).unwrap_or(true) {
                    self.quarantine_failed_stop(thread);
                }
                self.discard_cancelled_ticket(ticket);
            }
            res
        } else {
            Ok(FinishOutcome::NotActive)
        }
    }
}
impl Drop for Store {
    fn drop(&mut self) {
        if self.has_pending_unresolved_clears() {
            let _ = self.db.busy_timeout(std::time::Duration::from_millis(0));
            let _ = self.flush_pending_unresolved_clears_if_any();
            let _ = self.db.busy_timeout(std::time::Duration::from_secs(5));
        }
        let _ = self.stop();
    }
}

/// Test stores must satisfy the same ownership rules on every runner, even
/// when the process inherits a permissive umask. Never change process umask.
#[cfg(test)]
pub(crate) fn private_test_dir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.prefix("cmspark-private-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.tempdir().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "native-runtime")]
    #[test]
    fn startup_schema_batch_rolls_back_on_incompatible_project_table() {
        let dir = private_test_dir();
        let path = dir.path().join("conversations.sqlite3");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE project_bindings(thread INTEGER PRIMARY KEY);")
            .unwrap();
        assert!(Store::init(db, None).is_err());
        let db = Connection::open(&path).unwrap();
        let registered = |name: &str| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
                [name],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
        };
        assert!(registered("threads") && registered("project_bindings"));
        assert!(!registered("panel_documents") && !registered("projects"));
        db.execute_batch("DROP TABLE project_bindings;").unwrap();
        let store = Store::init(db, None).unwrap();
        assert!(store.db.is_autocommit());
        assert_eq!(store.quick_projects().unwrap().0, 0);
    }
    #[cfg(feature = "native-runtime")]
    #[test]
    fn locked_profile_rolls_back_schema_when_recovery_setup_fails() {
        let dir = private_test_dir();
        let path = dir.path().join("conversations.sqlite3");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE archive_recovery(incompatible INTEGER);
                          INSERT INTO archive_recovery VALUES(88);",
        )
        .unwrap();
        drop(db);
        assert!(Store::open(dir.path()).is_err());
        let db = Connection::open(&path).unwrap();
        let retained: i64 = db
            .query_row("SELECT incompatible FROM archive_recovery", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(retained, 88);
        let partial: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN
             ('external_reviews','native_plans','native_schedules')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(partial, 0);
        db.execute_batch("DROP TABLE archive_recovery").unwrap();
        drop(db);
        let store = Store::open(dir.path()).unwrap();
        let size: i64 = store
            .db
            .query_row(
                "SELECT length(secret) FROM archive_recovery WHERE id=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(size, 32);
    }

    #[cfg(feature = "native-runtime")]
    #[test]
    fn incompatible_schedule_rolls_back_the_entire_plan_schema() {
        let dir = private_test_dir();
        let path = dir.path().join("conversations.sqlite3");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE native_schedules(plan INTEGER PRIMARY KEY);
             INSERT INTO native_schedules VALUES(77);",
        )
        .unwrap();
        assert!(Store::init(db, None).is_err());
        let db = Connection::open(&path).unwrap();
        let retained: i64 = db
            .query_row("SELECT plan FROM native_schedules", [], |row| row.get(0))
            .unwrap();
        assert_eq!(retained, 77);
        let partial: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN
             ('native_plans','native_plan_drafts','projects','panel_documents','external_reviews')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(partial, 0);
        db.execute_batch("DROP TABLE native_schedules").unwrap();
        let store = Store::init(db, None).unwrap();
        assert!(store.db.is_autocommit());
        let scheduled: i64 = store
            .db
            .query_row("SELECT count(*) FROM native_schedules", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(scheduled, 0);
    }

    #[cfg(unix)]
    #[test]
    fn writable_by_others_is_rejected_before_any_store_file_is_created() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = private_test_dir();
        assert_eq!(
            fs::metadata(tmp.path()).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let child = tmp.path().join("unsafe");
        fs::create_dir(&child).unwrap();
        for mode in [0o770, 0o707] {
            fs::set_permissions(&child, fs::Permissions::from_mode(mode)).unwrap();
            assert!(Store::open(&child).is_err());
            assert_eq!(
                fs::metadata(&child).unwrap().permissions().mode() & 0o777,
                mode
            );
            assert_eq!(fs::read_dir(&child).unwrap().count(), 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_directory_lock_or_database_never_writes_through() {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
        let tmp = private_test_dir();
        let target = tmp.path().join("target");
        let path = tmp.path().join("data");
        fs::create_dir(&target).unwrap();
        symlink(&target, &path).unwrap();
        assert!(Store::open(&path).is_err());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        fs::remove_file(&path).unwrap();
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        for name in ["native.lock", "conversations.sqlite3"] {
            let other = target.join(name);
            symlink(&other, path.join(name)).unwrap();
            assert!(Store::open(&path).is_err());
            assert!(!other.exists());
            File::create(&other).unwrap();
            assert!(Store::open(&path).is_err());
            assert_eq!(fs::metadata(&other).unwrap().len(), 0);
            fs::remove_file(path.join(name)).unwrap();
        }
        drop(Store::open(&path).unwrap());
        assert_eq!(
            fs::metadata(path.join("native.lock"))
                .unwrap()
                .permissions()
                .mode()
                & 0o077,
            0
        );
    }

    #[cfg(unix)]
    #[test]
    fn existing_store_is_private_and_never_tightens_a_hardlink_target() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = private_test_dir();
        let root = tmp.path().join("native");
        let db = root.join("conversations.sqlite3");
        drop(Store::open(&root).unwrap());
        for (path, mode) in [(&root, 0o755), (&db, 0o644)] {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
        drop(Store::open(&root).unwrap());
        for path in [&root, &db, &root.join("native.lock")] {
            assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
        }
        let other = tmp.path().join("other");
        fs::hard_link(&db, &other).unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Store::open(&root).is_err());
        assert_eq!(
            fs::metadata(&other).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[test]
    fn sidebar_interruption_only_marks_the_unfinished_last_turn() {
        let tmp = private_test_dir();
        let path = tmp.path().join("snapshot");
        let interrupted = {
            let mut db = Store::memory();
            let done = db.begin("另一个对话", false).unwrap();
            db.delta(done.ticket, "正常返回");
            db.finish(done.ticket, Ok(())).unwrap();
            db.select(0).unwrap();
            db.begin("未完成的问题", false).unwrap();
            assert!(db.list("", false).unwrap().iter().all(|t| !t.interrupted));
            db.vacuum_snapshot_for_crash_test(&path.join("conversations.sqlite3"))
                .unwrap();
            db.selected
        };
        let mut db = Store::open(&path).unwrap();
        let rows = db.list("", false).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|t| t.interrupted == (t.id == interrupted)));
        db.select(interrupted).unwrap();
        let follow = db.begin("继续", false).unwrap();
        db.delta(follow.ticket, "已继续");
        db.finish(follow.ticket, Ok(())).unwrap();
        assert!(
            db.list("未完成", false)
                .unwrap()
                .iter()
                .all(|t| !t.interrupted)
        );
    }

    #[test]
    fn malformed_failure_is_never_success_or_a_live_reply() {
        for error in ["", "  ", "live", " live "] {
            let mut s = Store::memory();
            let ticket = s.begin("问题", false).unwrap().ticket;
            s.finish(ticket, Err(error.into())).unwrap();
            assert_eq!(s.lines.last().unwrap().state, "生成失败");
            assert!(s.begin("问题", true).is_ok());
        }
    }

    #[test]
    fn stale_mutations_cannot_report_success_or_overwrite_a_closed_reply() {
        let mut s = Store::memory();
        assert!(s.rename("不存在").is_err());
        assert!(s.pin().is_err());
        assert!(s.archive(true).is_err());
        let req = s.begin("开场", false).unwrap();
        let id = s.selected;
        s.save_draft("草稿").unwrap();
        s.delta(req.ticket, "迟到消息");
        s.db.execute(
            "UPDATE lines SET body='先前保存的回答',state='' WHERE state='live'",
            [],
        )
        .unwrap();
        assert!(s.finish(req.ticket, Ok(())).is_err());
        assert!(!s.busy());
        assert!(!s.delta(req.ticket, "迟到消息"));
        assert!(req.cancel.load(Ordering::Acquire));
        assert_eq!(s.selected, id);
        assert_eq!(s.draft().unwrap(), "草稿");
        assert_eq!(s.lines[1].body, "先前保存的回答");
        s.db.execute("DELETE FROM threads WHERE id=?", [id])
            .unwrap();
        assert!(s.delete().is_err());
        assert_eq!(s.draft().unwrap(), "草稿");
    }

    #[test]
    fn retry_cannot_remove_an_answer_that_has_finished_since_selection() {
        let mut s = Store::memory();
        let req = s.begin("开场", false).unwrap();
        s.finish(req.ticket, Err("网络中断".into())).unwrap();
        s.db.execute("UPDATE lines SET body='已完成',state='' WHERE user=0", [])
            .unwrap();
        assert!(s.begin("开场", true).is_err());
        s.select(s.selected).unwrap();
        assert_eq!(s.lines[1].body, "已完成");
        s.db.execute("DELETE FROM lines WHERE user=0", []).unwrap();
        s.select(s.selected).unwrap();
        assert!(s.begin("不应附加到不完整的历史", false).is_err());
        assert!(!s.busy());
    }

    #[test]
    fn connection_settings_rollback_together_on_partial_write() {
        let s = Store::memory();
        s.set("theme", "dark").unwrap();
        s.set_connection("http://127.0.0.1:1234", "local-a")
            .unwrap();
        for forbidden in [
            "https://provider.test/v1",
            "http://localhost:1234",
            "http://127.0.0.1:8000/v1?token=x",
        ] {
            assert!(s.set_connection(forbidden, "unapproved").is_err());
        }
        s.db.execute_batch(
            "CREATE TEMP TRIGGER skip_model BEFORE UPDATE ON preferences
         WHEN NEW.k='model' BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
        assert!(
            s.set_connection("http://127.0.0.1:5678", "local-b")
                .is_err()
        );
        assert_eq!(
            s.get("base").unwrap().as_deref(),
            Some("http://127.0.0.1:1234")
        );
        assert_eq!(s.get("model").unwrap().as_deref(), Some("local-a"));
        assert_eq!(s.get("theme").unwrap().as_deref(), Some("dark"));
        s.db.execute_batch("DROP TRIGGER skip_model").unwrap();
        s.set_connection("http://127.0.0.1:5678", "local-b")
            .unwrap();
        assert_eq!(
            s.get("base").unwrap().as_deref(),
            Some("http://127.0.0.1:5678")
        );
        assert_eq!(s.get("model").unwrap().as_deref(), Some("local-b"));
    }

    #[test]
    fn desktop_date_is_stable_for_the_day_and_recomputed_on_retry() {
        let mut db = Store::memory();
        let prompt = "帮我查看下今天大盘运行情况";
        let send = |db: &mut Store, retry, stamp: &str| {
            db.begin(prompt, retry)
                .unwrap()
                .with_local_date(chrono::DateTime::parse_from_rfc3339(stamp).unwrap())
        };
        let first = send(&mut db, false, "2026-12-16T00:01:02+05:45");
        let reference = first.messages[0]["content"].as_str().unwrap();
        assert!(reference.contains("2026-12-16（星期三，UTC+05:45）"));
        assert!(reference.contains("发布日期") && reference.contains("数据对应时间"));
        db.stop().unwrap();
        let same = send(&mut db, true, "2026-12-16T23:59:59+05:45");
        assert_eq!(same.messages, first.messages);
        db.stop().unwrap();
        let later = send(&mut db, true, "2026-12-17T00:00:00+05:45");
        let updated = later.messages[0]["content"].as_str().unwrap();
        assert!(updated.contains("2026-12-17（星期四，UTC+05:45）"));
        assert!(!updated.contains("2026-12-16"));
        assert_eq!(later.messages.len(), 2);
        assert_eq!(later.messages[1], json!({"role":"user","content":prompt}));
        assert!(db.delta(later.ticket, "请核对来源"));
        db.finish(later.ticket, Ok(())).unwrap();
        let next = db.begin("继续", false).unwrap();
        assert_eq!(
            next.messages,
            [
                json!({"role":"user","content":prompt}),
                json!({"role":"assistant","content":"请核对来源"}),
                json!({"role":"user","content":"继续"}),
            ]
        );
    }

    #[cfg(feature = "native-runtime")]
    #[test]
    fn desktop_web_date_preserves_the_template_and_retry_guard() {
        let mut db = Store::memory();
        db.host_create(&json!({"id":"dated"})).unwrap();
        let id = db.host_id("dated", false).unwrap();
        db.pack_request(
            &json!({"type":"pack.save_user","user_gesture":true,"name":"核验来源",
                "system_prompt_append":"列出原始来源","apply_thread_id":"dated"}),
            |_| false,
        )
        .unwrap();
        db.select(id).unwrap();
        let prefix = db.pack_prefix(id).unwrap().unwrap();
        let prompt = "查看当前网页";
        let req = db.begin_web(prompt).unwrap().with_local_date(
            chrono::DateTime::parse_from_rfc3339("2026-12-20T23:59:59-03:30").unwrap(),
        );
        assert_eq!(req.messages.len(), 2);
        assert_eq!(req.messages[0]["role"], "system");
        assert!(
            req.messages[0]["content"]
                .as_str()
                .unwrap()
                .starts_with(&format!(
                    "{prefix}\n\n设备本地日期 2026-12-20（星期日，UTC-03:30）"
                ))
        );
        assert_eq!(req.messages[1], json!({"role":"user","content":prompt}));
        let req = req.with_reference(Some("已核对的参考材料"));
        assert!(
            req.messages[0]["content"]
                .as_str()
                .unwrap()
                .starts_with(&prefix)
        );
        assert_eq!(
            req.messages[1]["content"],
            format!("已核对的参考材料\n\n本轮用户请求\n{prompt}")
        );
        assert_eq!(db.pack_prefix(id).unwrap().unwrap(), prefix);
        db.stop().unwrap();
        assert!(db.begin(prompt, true).is_err());
        assert_eq!(db.lines[0].body, prompt);
    }

    #[test]
    #[cfg(feature = "native-runtime")]
    fn retry_upgrade_uses_a_recorded_public_route_and_keeps_the_old_failure() {
        let dir = private_test_dir();
        let prompt = "查询公开资料";
        let (thread, prior) = {
            let mut db = Store::open(dir.path()).unwrap();
            let req = db.begin_public_research(prompt).unwrap();
            let prior = db.lines.last().unwrap().id;
            db.finish(req.ticket, Err("旧版连接失败".into())).unwrap();
            // Simulate a pre-marker installation with only the route journal.
            db.exec_sql_for_test(
                "DROP TABLE public_query_turns;
                 INSERT INTO native_diagnostics(line,created,entry_surface,delivery_mode,
                    routing_reason,stage,toolset_version,provider,error_code,tool_category)
                 SELECT id,cast(unixepoch('subsec')*1000 AS INTEGER),'main','public_research',
                    'public_research_eligible','route','research_v2','local','none','none'
                 FROM lines WHERE user=0;",
            )
            .unwrap();
            (db.selected, prior)
        };
        let mut db = Store::open(dir.path()).unwrap();
        db.select(thread).unwrap();
        assert!(db.lines[1].public_query);
        let attempt = db.begin_public_attempt(prompt, true).unwrap();
        assert_eq!(attempt.messages, [json!({"role":"user","content":prompt})]);
        db.finish(attempt.ticket, Err("仍不可用".into())).unwrap();
        db.select(thread).unwrap();
        assert_eq!(db.lines.len(), 4);
        assert_eq!(db.lines[1].id, prior);
        assert_eq!(db.lines[1].state, "旧版连接失败");
        assert_eq!(db.lines[3].state, "仍不可用");
        let text = db.begin(prompt, true).unwrap();
        db.finish(text.ticket, Err("文字失败".into())).unwrap();
        assert!(db.begin_public_attempt(prompt, true).is_err());
        assert_eq!(db.lines.len(), 6);
    }

    #[test]
    fn retry_after_a_crash_survives_an_offline_attempt_without_replaying_partial_text() {
        let tmp = private_test_dir();
        let path = tmp.path().join("snapshot");
        let id = {
            let mut s = Store::memory();
            let a = s.begin("行程", false).unwrap();
            s.delta(a.ticket, "周一出发，");
            s.stop().unwrap();
            s.db.execute("UPDATE lines SET state='live' WHERE user=0", [])
                .unwrap();
            s.save_draft("返程呢").unwrap();
            s.vacuum_snapshot_for_crash_test(&path.join("conversations.sqlite3"))
                .unwrap();
            s.selected
        };
        {
            let mut s = Store::open(&path).unwrap();
            s.select(id).unwrap();
            assert_eq!(s.lines[1].state, "上次生成意外中断");
            let b = s.begin("行程", true).unwrap();
            assert_eq!(b.messages, [json!({"role":"user","content":"行程"})]);
            s.finish(b.ticket, Err("连接失败".into())).unwrap();
        }
        let mut s = Store::open(&path).unwrap();
        s.select(id).unwrap();
        assert_eq!(s.lines[1].body, "周一出发，");
        assert_eq!(s.lines[1].state, "上次生成意外中断");
        assert_eq!(s.lines.len(), 4);
        let c = s.begin("行程", true).unwrap();
        assert_eq!(c.messages.len(), 1);
        s.delta(c.ticket, "完整答复");
        s.finish(c.ticket, Ok(())).unwrap();
        assert_eq!(s.lines.len(), 6);
        assert_eq!(s.lines[3].state, "连接失败");
        assert_eq!(s.lines[5].body, "完整答复");
        assert_eq!(s.draft().unwrap(), "返程呢");
        let next = s.begin("继续", false).unwrap();
        assert_eq!(next.messages.len(), 3);
        assert_eq!(next.messages[1]["content"], "完整答复");
    }

    #[test]
    fn stop_then_retry_rejects_late_events() {
        let mut s = Store::memory();
        let a = s.begin("你好", false).unwrap();
        assert!(s.begin("busy", false).is_err());
        assert!(s.delta(a.ticket, "old"));
        s.save_draft("next").unwrap();
        s.stop().unwrap();
        assert!(a.cancel.load(Ordering::Acquire));
        let b = s.begin("你好", true).unwrap();
        assert!(!s.delta(a.ticket, "污染"));
        s.finish(a.ticket, Ok(())).unwrap();
        assert!(s.sending());
        assert!(s.delta(b.ticket, "新的"));
        s.finish(b.ticket, Ok(())).unwrap();
        assert_eq!(s.lines[1].body, "old");
        assert_eq!(s.lines[1].state, "已停止生成");
        assert_eq!(s.lines[3].body, "新的");
        assert_eq!(s.draft().unwrap(), "next");
        assert_eq!(s.begin("下一条", false).unwrap().messages.len(), 3);
    }
    #[test]
    #[cfg(unix)]
    fn inherited_descriptor_does_not_own_the_reopened_store() {
        let dir = private_test_dir();
        let db = Store::open(dir.path()).unwrap();
        let owner = db._lock.as_ref().unwrap().clone();
        let inherited = owner.try_clone().unwrap();
        drop(db);
        assert!(Store::open(dir.path()).is_err());
        drop(owner);
        let reopened = Store::open(dir.path()).unwrap();
        drop(inherited);
        assert!(Store::open(dir.path()).is_err());
        drop(reopened);
        assert!(Store::open(dir.path()).is_ok());
    }

    #[test]
    fn history_search_keeps_literal_matches_case_and_original_excerpt() {
        let mut s = Store::memory();
        let first = s.begin("整理日程", false).unwrap();
        s.delta(first.ticket, "一二三四五六七八 📦青瓷%_' 风铃 MiXeD-版本9");
        s.finish(first.ticket, Ok(())).unwrap();
        let id = s.selected;
        let answer = s.lines[1].id;
        s.rename("核对东岸Qa清单").unwrap();
        #[cfg(feature = "native-runtime")]
        {
            let (project, _) = s.quick_create_project("海岚Ops", 0).unwrap();
            s.quick_set_project(&s.public_id(id).unwrap(), Some(&project), 1)
                .unwrap();
            for term in ["海岚", "海岚oPs"] {
                assert_eq!(s.list(term, false).unwrap()[0].id, id);
            }
        }
        let metadata = json!({
            "topic_folder": "工单Ab", "user_tags": ["值班Cd"],
            "digest": {"tldr": "接力Ef", "tags": ["确认Gh"], "bullets": ["余量Ij"]}
        });
        s.db.execute(
            "UPDATE host_threads SET metadata=? WHERE thread=?",
            params![metadata.to_string(), id],
        )
        .unwrap();
        for term in [
            "东岸", "东岸qa", "工单", "工单aB", "值班", "值班CD", "接力", "接力EF", "确认",
            "确认gh", "余量", "余量ij",
        ] {
            let rows = s.list(term, false).unwrap();
            assert_eq!(rows.len(), 1, "{term}");
            assert!(rows[0].hit.is_none());
        }
        for (term, original) in [
            ("📦青瓷%_'", "📦青瓷%_'"),
            ("mixed-版本9", "MiXeD-版本9"),
            ("版本9", "版本9"),
        ] {
            let rows = s.list(term, false).unwrap();
            let hit = rows[0].hit.as_ref().unwrap();
            assert_eq!(hit.line, answer);
            assert_eq!(&hit.excerpt[hit.highlight.clone()], original);
        }
        assert!(s.list("青%风铃", false).unwrap().is_empty());
    }

    #[test]
    fn history_search_narrows_then_backspaces_and_tracks_both_writers() {
        let dir = private_test_dir();
        let s = Store::open(dir.path()).unwrap();
        s.db.execute_batch(
            "INSERT INTO threads(id,title,updated,archived) VALUES
            (1,'荷花港',1,0),(2,'荷花园',2,0),(3,'荷花港',3,1),(4,'梅园',4,0),(5,'梅园',5,0)",
        )
        .unwrap();
        let hits = |q, archived| {
            s.list(q, archived)
                .unwrap()
                .into_iter()
                .map(|r| r.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(hits("荷", false), [2, 1]);
        assert_eq!(hits("荷花港", false), [1]);
        assert!(hits("荷花港站", false).is_empty());
        assert_eq!(hits("荷花", false), [2, 1]);
        assert_eq!(s.history_prefix.borrow().as_ref().unwrap().query, "荷");
        assert_eq!(hits("荷花", true), [3]);
        assert_eq!(hits("荷花", false), [2, 1]);
        s.db.execute("UPDATE threads SET title='荷花港' WHERE id=4", [])
            .unwrap();
        assert_eq!(hits("荷花港", false), [4, 1]);
        let other = Connection::open(dir.path().join("conversations.sqlite3")).unwrap();
        other
            .execute("UPDATE threads SET title='荷花港' WHERE id=5", [])
            .unwrap();
        assert_eq!(hits("荷花港", false), [5, 4, 1]);
        assert_eq!(hits("", false), [5, 4, 2, 1]);
        assert!(s.history_prefix.borrow().is_none());
    }

    #[test]
    fn history_search_preserves_case_sensitive_id_priority_over_pins() {
        let s = Store::memory();
        s.db.execute_batch(
            "INSERT INTO threads(id,title,updated,pinned) VALUES
                (1,'准确编号',1,0),(2,'大小写不同',2,1),(3,'前缀',3,1),(4,'标题 Qa91',4,1);
             UPDATE host_threads SET public_id=CASE thread
                WHEN 1 THEN 'Qa91' WHEN 2 THEN 'qa91' WHEN 3 THEN 'qa91more' ELSE 'other' END;",
        )
        .unwrap();
        assert_eq!(s.list("Qa9", false).unwrap().len(), 1);
        let rows = s.list("Qa91", false).unwrap();
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [1, 2, 3, 4]);
    }

    #[test]
    fn persistence_search_archive_and_lock() {
        let dir = private_test_dir();
        let mut s = Store::open(dir.path()).unwrap();
        assert!(Store::open(dir.path()).is_err());
        let a = s.begin("标题", false).unwrap();
        let id = s.selected;
        let public_id = s.list("", false).unwrap().remove(0).public_id;
        let prefix = format!("#{}", public_id[..8].to_uppercase());
        s.select(0).unwrap();
        assert!(!s.delta(a.ticket, "关键字"));
        s.finish(a.ticket, Ok(())).unwrap();
        assert!(s.lines.is_empty());
        s.select(id).unwrap();
        s.pin().unwrap();
        s.rename("重命名").unwrap();
        s.save_draft("new").unwrap();
        drop(s);
        let mut s = Store::open(dir.path()).unwrap();
        let rows = s.list("关键字", false).unwrap();
        assert!(rows[0].pinned);
        assert_eq!(rows[0].title, "重命名");
        assert_eq!(rows[0].public_id, public_id);
        for query in [&prefix, &public_id] {
            assert_eq!(s.list(query, false).unwrap()[0].id, id);
        }
        s.select(id).unwrap();
        assert_eq!(s.draft().unwrap(), "new");
        s.archive(true).unwrap();
        assert!(s.list("", false).unwrap().is_empty());
        assert!(s.list(&prefix, false).unwrap().is_empty());
        assert_eq!(s.list(&prefix, true).unwrap()[0].public_id, public_id);
        assert_eq!(s.list("", true).unwrap().len(), 1);
        s.select(id).unwrap();
        assert!(s.begin("test", false).is_err());
        s.archive(false).unwrap();
        s.select(id).unwrap();
        s.delete().unwrap();
        assert!(s.select(id).is_err());
        assert!(s.list("", false).unwrap().is_empty());
    }
}
