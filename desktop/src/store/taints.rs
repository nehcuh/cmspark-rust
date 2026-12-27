//! Message- and evidence-level taint sets (set union, never scalar collapse)
//! and receiver-bound disclosure checks. Missing `line_taints` rows default to
//! `UnknownLegacy`, never `Public`.
use super::{Connection, OptionalExtension, Result, db_error, params};
use ring::digest::{SHA256, digest};
use std::collections::BTreeSet;

const BIT_PRIVATE_LOCAL: i64 = 1 << 0;
const BIT_LOGGED_IN_CHROME: i64 = 1 << 1;
const BIT_UNKNOWN_LEGACY: i64 = 1 << 2;
const BIT_TAB_METADATA: i64 = 1 << 3;
const BIT_VISUAL_FRAMES: i64 = 1 << 4;
pub(crate) const LEGACY_HISTORY_NOTICE: &str = "旧版记录未标明来源，已暂停发送。新建对话可不带旧记录继续。要接着聊，请在桌面「设置 → 浏览器扩展」核对模型，确认允许「本机文件外发」和「已登录 Chrome 外发」后重新发送。这两项授权也适用于此模型的其他对话。";
const KNOWN_MASK: i64 = BIT_PRIVATE_LOCAL
    | BIT_LOGGED_IN_CHROME
    | BIT_UNKNOWN_LEGACY
    | BIT_TAB_METADATA
    | BIT_VISUAL_FRAMES;

#[cfg(feature = "native-runtime")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReceiverGrantOp<'a> {
    /// Insert or refresh the receiver's `PublicResearch` disclosure grant (used on explicit
    /// surface/receiver authorization or restrictive saves that keep an authorized receiver).
    GrantOrKeep(&'a str),
    /// Require that an independently established `PublicResearch` receiver grant ALREADY exists
    /// inside the atomic SQLite transaction without ever minting one (`R19-P1-03`).
    RequireExisting(&'a str),
    /// Delete all `PublicResearch` receiver grants.
    RevokeAll,
}

#[cfg(feature = "native-runtime")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SidepanelEmergencyOp {
    Preserve,
    Set,
    Clear,
}

#[cfg(feature = "native-runtime")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RestrictiveSaveError {
    /// Reading `research_revocations` or `receiver_grants` failed inside `BEGIN IMMEDIATE`
    /// before any write (`R15-P1-04`): caller preserves requested surviving scope and retries!
    LookupFailed(String),
    /// Acquiring `BEGIN IMMEDIATE` or writing/committing preferences/grants/markers failed.
    /// `confirmed_fallback == true` means the transaction ALREADY conclusively established
    /// that the requested surviving surface scope cannot survive (missing grant or newer
    /// global/receiver revocation), even if a subsequent write or `tx.commit()` returned
    /// `SQLITE_BUSY` (`R25-P1-03`)!
    WriteFailed {
        reason: String,
        confirmed_fallback: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum TaintClass {
    PrivateLocal,
    LoggedInChrome,
    UnknownLegacy,
    TabMetadata,
    VisualFrames,
}

impl TaintClass {
    const fn bit(self) -> i64 {
        match self {
            Self::PrivateLocal => BIT_PRIVATE_LOCAL,
            Self::LoggedInChrome => BIT_LOGGED_IN_CHROME,
            Self::UnknownLegacy => BIT_UNKNOWN_LEGACY,
            Self::TabMetadata => BIT_TAB_METADATA,
            Self::VisualFrames => BIT_VISUAL_FRAMES,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TaintSet {
    classes: BTreeSet<TaintClass>,
}

impl TaintSet {
    pub(crate) fn public() -> Self {
        Self::default()
    }

    pub(crate) fn singleton(class: TaintClass) -> Self {
        let mut set = Self::default();
        set.insert(class);
        set
    }

    pub(crate) fn unknown_legacy() -> Self {
        Self::singleton(TaintClass::UnknownLegacy)
    }

    /// A missing row (`None`) in `line_taints` represents legacy/unclassified data
    /// and MUST fail closed as `{UnknownLegacy}`, never `Public`.
    pub(crate) fn from_db(mask: Option<i64>) -> Self {
        let Some(mask) = mask else {
            return Self::unknown_legacy();
        };
        let mut set = Self::default();
        if mask & BIT_PRIVATE_LOCAL != 0 {
            set.insert(TaintClass::PrivateLocal);
        }
        if mask & BIT_LOGGED_IN_CHROME != 0 {
            set.insert(TaintClass::LoggedInChrome);
        }
        if mask & BIT_TAB_METADATA != 0 {
            set.insert(TaintClass::TabMetadata);
        }
        if mask & BIT_VISUAL_FRAMES != 0 {
            set.insert(TaintClass::VisualFrames);
        }
        if mask & BIT_UNKNOWN_LEGACY != 0 || mask < 0 || (mask & !KNOWN_MASK) != 0 {
            set.insert(TaintClass::UnknownLegacy);
        }
        set
    }

    pub(crate) fn to_mask(&self) -> i64 {
        self.classes.iter().fold(0i64, |acc, c| acc | c.bit())
    }

    pub(crate) fn is_public(&self) -> bool {
        self.classes.is_empty()
    }

    pub(crate) fn insert(&mut self, class: TaintClass) {
        self.classes.insert(class);
    }

    pub(crate) fn remove(&mut self, class: TaintClass) {
        self.classes.remove(&class);
    }

    pub(crate) fn union_with(&mut self, other: &Self) {
        self.classes.extend(other.classes.iter().copied());
    }

    #[cfg(test)]
    pub(crate) fn union(&self, other: &Self) -> Self {
        let mut out = self.clone();
        out.union_with(other);
        out
    }

    #[cfg(any(test, feature = "native-runtime"))]
    pub(crate) fn contains(&self, class: TaintClass) -> bool {
        self.classes.contains(&class)
    }

    pub(crate) fn classes(&self) -> &BTreeSet<TaintClass> {
        &self.classes
    }

    #[cfg_attr(not(feature = "native-runtime"), allow(dead_code))]
    pub(crate) fn required_categories(&self) -> Vec<DataCategory> {
        let mut cats = BTreeSet::new();
        for &class in &self.classes {
            match class {
                TaintClass::PrivateLocal => {
                    cats.insert(DataCategory::LocalFilesDisclosure);
                }
                TaintClass::LoggedInChrome => {
                    cats.insert(DataCategory::LoggedInChromeRead);
                }
                TaintClass::TabMetadata => {
                    cats.insert(DataCategory::TabMetadataDisclosure);
                }
                TaintClass::VisualFrames => {
                    cats.insert(DataCategory::VisualFrames);
                }
                TaintClass::UnknownLegacy => {
                    cats.insert(DataCategory::LocalFilesDisclosure);
                    cats.insert(DataCategory::LoggedInChromeRead);
                }
            }
        }
        cats.into_iter().collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum DataCategory {
    PublicResearch,
    LocalFilesDisclosure,
    TabMetadataDisclosure,
    LoggedInChromeRead,
    VisualFrames,
}

#[cfg_attr(not(feature = "native-runtime"), allow(dead_code))]
impl DataCategory {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::PublicResearch => "public_research",
            Self::LocalFilesDisclosure => "local_files_disclosure",
            Self::TabMetadataDisclosure => "tab_metadata_disclosure",
            Self::LoggedInChromeRead => "logged_in_chrome_read",
            Self::VisualFrames => "visual_frames",
        }
    }

    pub(crate) fn from_str(raw: &str) -> Option<Self> {
        match raw {
            "public_research" => Some(Self::PublicResearch),
            "local_files_disclosure" => Some(Self::LocalFilesDisclosure),
            "tab_metadata_disclosure" => Some(Self::TabMetadataDisclosure),
            "logged_in_chrome_read" => Some(Self::LoggedInChromeRead),
            "visual_frames" => Some(Self::VisualFrames),
            _ => None,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::PublicResearch => "公开研究（搜索与公开网页正文）",
            Self::LocalFilesDisclosure => "本机文件与资料外发",
            Self::TabMetadataDisclosure => "浏览器标签标题与站点外发",
            Self::LoggedInChromeRead => "已登录 Chrome 页面内容外发",
            Self::VisualFrames => "视觉画面与截图外发",
        }
    }
}

fn canonicalize_base_url(base: &str) -> String {
    let trimmed = base.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return trimmed.trim_end_matches('/').to_owned();
    };
    let split = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..split];
    let tail = rest[split..].trim_end_matches('/');
    format!(
        "{}://{}{}",
        scheme.to_ascii_lowercase(),
        authority.to_ascii_lowercase(),
        tail
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Receiver {
    pub(crate) provider: String,
    pub(crate) normalized_base: String,
    pub(crate) model: String,
}

impl Receiver {
    pub(crate) fn new(provider: crate::inference::Provider, base: &str, model: &str) -> Self {
        let normalized_base = canonicalize_base_url(base);
        Self {
            provider: provider.protocol().to_owned(),
            normalized_base,
            model: model.trim().to_owned(),
        }
    }

    pub(crate) fn from_endpoint(endpoint: &crate::inference::Endpoint, model: &str) -> Self {
        Self::new(endpoint.provider(), endpoint.base(), model)
    }

    pub(crate) fn fingerprint(&self) -> String {
        let raw = format!(
            "{}\0{}\0{}",
            self.provider, self.normalized_base, self.model
        );
        hex::encode(digest(&SHA256, raw.as_bytes()).as_ref())
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn display_label(&self) -> String {
        if self.normalized_base.is_empty() {
            self.model.clone()
        } else if self.model.is_empty() {
            self.normalized_base.clone()
        } else {
            format!("{} · {}", self.model, self.normalized_base)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReceiverGrants {
    pub(crate) receiver_fingerprint: String,
    pub(crate) categories: BTreeSet<DataCategory>,
}

impl ReceiverGrants {
    pub(crate) fn for_receiver(
        receiver: &Receiver,
        categories: impl IntoIterator<Item = DataCategory>,
    ) -> Self {
        Self {
            receiver_fingerprint: receiver.fingerprint(),
            categories: categories.into_iter().collect(),
        }
    }

    pub(crate) fn permits_category(&self, receiver: &Receiver, category: DataCategory) -> bool {
        self.receiver_fingerprint == receiver.fingerprint() && self.categories.contains(&category)
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn without_category(&self, category: DataCategory) -> Self {
        let mut next = self.clone();
        next.categories.remove(&category);
        next
    }

    /// Verify every taint class independently against the exact target receiver.
    /// Never collapses `PrivateLocal` and `LoggedInChrome` into a scalar max.
    pub(crate) fn permits_taints(
        &self,
        receiver: &Receiver,
        taints: &TaintSet,
    ) -> std::result::Result<(), TaintClass> {
        if taints.is_public() {
            return Ok(());
        }
        let same_receiver = self.receiver_fingerprint == receiver.fingerprint();
        for &class in taints.classes() {
            let allowed = same_receiver
                && match class {
                    TaintClass::PrivateLocal => self
                        .categories
                        .contains(&DataCategory::LocalFilesDisclosure),
                    TaintClass::LoggedInChrome => {
                        self.categories.contains(&DataCategory::LoggedInChromeRead)
                    }
                    TaintClass::TabMetadata => self
                        .categories
                        .contains(&DataCategory::TabMetadataDisclosure),
                    TaintClass::VisualFrames => {
                        self.categories.contains(&DataCategory::VisualFrames)
                    }
                    TaintClass::UnknownLegacy => {
                        self.categories
                            .contains(&DataCategory::LocalFilesDisclosure)
                            && self.categories.contains(&DataCategory::LoggedInChromeRead)
                    }
                };
            if !allowed {
                return Err(class);
            }
        }
        Ok(())
    }
}

pub(super) fn init(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction().map_err(db_error)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS line_taints(
            line INTEGER PRIMARY KEY REFERENCES lines(id) ON DELETE CASCADE,
            mask INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS receiver_grants(
            receiver_fingerprint TEXT NOT NULL,
            category TEXT NOT NULL,
            granted_at INTEGER NOT NULL,
            grant_gen INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(receiver_fingerprint, category)
        );
        CREATE TABLE IF NOT EXISTS receiver_grant_revocations(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            kind TEXT NOT NULL,
            target_fp TEXT NOT NULL,
            keep_fps_json TEXT NOT NULL,
            cutoff_gen INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS draft_taints(
            thread INTEGER PRIMARY KEY,
            mask INTEGER NOT NULL
        );
        CREATE TRIGGER IF NOT EXISTS cleanup_deleted_draft AFTER DELETE ON threads
        BEGIN
            DELETE FROM draft_taints WHERE thread = old.id;
        END;
        CREATE TABLE IF NOT EXISTS fleet_suggestions(
            thread_id TEXT PRIMARY KEY,
            mask INTEGER NOT NULL,
            subtasks TEXT NOT NULL,
            updated_at INTEGER NOT NULL,
            evicted INTEGER NOT NULL DEFAULT 0
        );
        CREATE TRIGGER IF NOT EXISTS cleanup_fleet_suggestions AFTER DELETE ON host_threads
        BEGIN
            DELETE FROM fleet_suggestions WHERE thread_id = old.public_id;
        END;
        CREATE TABLE IF NOT EXISTS job_taints(
            job INTEGER PRIMARY KEY,
            mask INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS research_revocations(
            scope TEXT PRIMARY KEY,
            revoked_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS thread_title_taints(
            thread INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            mask INTEGER NOT NULL
        );",
    )
    .map_err(db_error)?;
    let has_grant_gen: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('receiver_grants') WHERE name='grant_gen')",
            [],
            |r| r.get(0),
        )
        .map_err(db_error)?;
    if !has_grant_gen {
        tx.execute(
            "ALTER TABLE receiver_grants ADD COLUMN grant_gen INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(db_error)?;
    }
    let has_evicted: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('fleet_suggestions') WHERE name='evicted')",
            [],
            |r| r.get(0),
        )
        .map_err(db_error)?;
    if !has_evicted {
        tx.execute(
            "ALTER TABLE fleet_suggestions ADD COLUMN evicted INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(db_error)?;
    }
    // Atomically mark any non-evicted row whose `subtasks` JSON is structurally
    // invalid (e.g. `["old", null]`), OR saturated (>=64) specifically during the
    // legacy upgrade adding `evicted`, as `evicted = 1` (R10-P1-05, R11-P2-03).
    let to_evict: Vec<String> = {
        let mut stmt = tx
            .prepare("SELECT thread_id, subtasks FROM fleet_suggestions WHERE evicted = 0")
            .map_err(db_error)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(db_error)?;
        let mut out = Vec::new();
        for row in rows {
            let (tid, raw) = row.map_err(db_error)?;
            let needs_evict = match serde_json::from_str::<Vec<String>>(&raw) {
                Ok(items) => !has_evicted && items.len() >= 64,
                Err(_) => true,
            };
            if needs_evict {
                out.push(tid);
            }
        }
        out
    };
    for tid in to_evict {
        tx.execute(
            "UPDATE fleet_suggestions SET evicted = 1 WHERE thread_id = ?",
            [tid],
        )
        .map_err(db_error)?;
    }
    tx.commit().map_err(db_error)?;
    Ok(())
}

#[derive(Clone, Debug)]
pub(super) struct PendingUnresolvedClear {
    pub(super) quarantine_id: u64,
    pub(super) cutoff_gen: Option<u64>,
}

#[derive(Clone, Debug)]
pub(super) struct ScopedQuarantine {
    pub(super) id: u64,
    pub(super) target_fp: Option<String>,
    pub(super) keep_fps: Vec<String>,
    /// `None` means SQLite could not be read when the quarantine was armed (`R28-P1-02`),
    /// so this quarantine fails closed for EVERY grant until reliable SQLite recovery!
    pub(super) cutoff_gen: Option<u64>,
}

impl ScopedQuarantine {
    fn covers(&self, fp: &str, grant_gen: u64) -> bool {
        if let Some(cutoff) = self.cutoff_gen
            && grant_gen > cutoff
        {
            return false;
        }
        match self.target_fp.as_deref() {
            Some(target) => target == fp,
            None => !self.keep_fps.iter().any(|k| k == fp),
        }
    }
}

#[cfg_attr(not(feature = "native-runtime"), allow(dead_code))]
impl super::Store {
    pub(crate) const GRANT_SEQ_PREF: &'static str = "receiver_grant_seq";

    pub(crate) fn pref_u64_in(db: &Connection, key: &str) -> Result<u64> {
        let raw: Option<String> = db
            .query_row("SELECT v FROM preferences WHERE k=?1", [key], |r| r.get(0))
            .optional()
            .map_err(db_error)?;
        Ok(raw
            .as_deref()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0))
    }

    pub(crate) fn current_grant_seq_in(db: &Connection) -> Result<u64> {
        let pref = Self::pref_u64_in(db, Self::GRANT_SEQ_PREF)?;
        let max_grant: i64 = db
            .query_row(
                "SELECT COALESCE(MAX(grant_gen), 0) FROM receiver_grants",
                [],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        let max_rev: i64 = db
            .query_row(
                "SELECT COALESCE(MAX(cutoff_gen), 0) FROM receiver_grant_revocations",
                [],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        Ok(pref.max(max_grant.max(0) as u64).max(max_rev.max(0) as u64))
    }

    pub(crate) fn next_grant_seq_in(db: &Connection, min_floor: u64) -> Result<u64> {
        let cur = Self::current_grant_seq_in(db)?.max(min_floor);
        let next = cur.saturating_add(1);
        Self::write_pref_in(db, Self::GRANT_SEQ_PREF, &next.to_string())?;
        Ok(next)
    }

    pub(crate) fn current_grant_seq_resolved(&self) -> (u64, bool) {
        let mem = self.in_memory_grant_seq.get();
        match Self::current_grant_seq_in(&self.db) {
            Ok(db_seq) => {
                let max_val = mem.max(db_seq);
                self.in_memory_grant_seq.set(max_val);
                (max_val, true)
            }
            Err(_) => (mem, false),
        }
    }

    #[cfg(test)]
    pub(crate) fn current_grant_seq_best_effort(&self) -> u64 {
        self.current_grant_seq_resolved().0
    }

    #[cfg(test)]
    pub(crate) fn in_memory_grant_seq_for_test(&self) -> u64 {
        self.in_memory_grant_seq.get()
    }

    #[cfg(test)]
    pub(crate) fn set_in_memory_grant_seq_for_test(&self, val: u64) {
        self.in_memory_grant_seq.set(val);
    }

    pub(crate) fn has_pending_unresolved_clears(&self) -> bool {
        !self.pending_unresolved_clears.borrow().is_empty()
    }

    fn alloc_quarantine_id(&self) -> u64 {
        let next = self.next_quarantine_id.get().saturating_add(1);
        self.next_quarantine_id.set(next);
        next
    }

    pub(crate) fn record_durable_receiver_revocation_at_cutoff_in(
        db: &Connection,
        kind: &str,
        target_fp: &str,
        keep_fps: &[String],
        exact_cutoff: Option<u64>,
        min_floor: u64,
    ) -> Result<u64> {
        let cutoff = match exact_cutoff {
            Some(c) => {
                let cur = Self::current_grant_seq_in(db)?.max(min_floor);
                if c > cur {
                    Self::write_pref_in(db, Self::GRANT_SEQ_PREF, &c.to_string())?;
                }
                c
            }
            None => Self::next_grant_seq_in(db, min_floor)?,
        };
        let keep_json =
            serde_json::to_string(keep_fps).map_err(|_| "未能序列化保留接收方清单。".to_owned())?;
        let changed = db
            .execute(
                "INSERT INTO receiver_grant_revocations(kind, target_fp, keep_fps_json, cutoff_gen)
                 VALUES(?1, ?2, ?3, ?4)",
                params![kind, target_fp, &keep_json, cutoff as i64],
            )
            .map_err(db_error)?;
        let row_id = db.last_insert_rowid();
        let verified: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM receiver_grant_revocations WHERE id=?1 AND cutoff_gen=?2)",
                params![row_id, cutoff as i64],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if changed != 1 || !verified {
            return Err("未能持久化接收方授权撤销记录。".into());
        }
        Ok(cutoff)
    }

    pub(crate) fn record_durable_receiver_revocation_in(
        db: &Connection,
        kind: &str,
        target_fp: &str,
        keep_fps: &[String],
        min_floor: u64,
    ) -> Result<u64> {
        Self::record_durable_receiver_revocation_at_cutoff_in(
            db, kind, target_fp, keep_fps, None, min_floor,
        )
    }

    /// Materialize any outstanding unresolved `clear_connection()` revocations inside an
    /// active SQLite transaction against the PRE-CHANGE pinned Minutes receiver (`R28-P1-01`,
    /// `R28-P1-02`, `R28-P1-03`) BEFORE any binding change or new grant commits!
    pub(crate) fn materialize_pending_unresolved_clears_in(
        &self,
        tx: &Connection,
        pre_change_minutes_fp: Option<&str>,
    ) -> Result<Vec<(u64, u64)>> {
        let entries = self.pending_unresolved_clears.borrow().clone();
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        Self::invalidate_unbound_legacy_in(tx)?;
        Self::bump_receiver_epoch_in(tx)?;
        Self::record_receiver_invalidation_in(tx)?;
        let keep: Vec<String> = pre_change_minutes_fp
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut materialized = Vec::with_capacity(entries.len());
        let mut floor = self.in_memory_grant_seq.get();
        for entry in entries {
            let cutoff = Self::record_durable_receiver_revocation_at_cutoff_in(
                tx,
                "all_except",
                "",
                &keep,
                entry.cutoff_gen,
                floor,
            )?;
            floor = floor.max(cutoff);
            materialized.push((entry.quarantine_id, cutoff));
        }
        Ok(materialized)
    }

    pub(crate) fn commit_materialized_unresolved_clears(&self, materialized: &[(u64, u64)]) {
        if materialized.is_empty() {
            return;
        }
        let mut max_cutoff = self.in_memory_grant_seq.get();
        for &(qid, cutoff) in materialized {
            max_cutoff = max_cutoff.max(cutoff);
            self.pending_unresolved_clears
                .borrow_mut()
                .retain(|e| e.quarantine_id != qid);
            self.scoped_revocation_quarantines
                .borrow_mut()
                .retain(|q| q.id != qid);
        }
        self.in_memory_grant_seq.set(max_cutoff);
    }

    /// Cross-feature pinned Minutes receiver lookup (`R29-P2`): even in `--no-default-features`
    /// builds sharing the same SQLite database, reads `native_task_profiles` + `local_profiles`
    /// directly so clearing/switching chat connections NEVER discards independently pinned
    /// Minutes grants!
    #[cfg(not(feature = "native-runtime"))]
    pub(crate) fn pinned_minutes_fingerprint_in(db: &Connection) -> Result<Option<String>> {
        let read_pref = |key: &str| -> Result<Option<String>> {
            db.query_row("SELECT v FROM preferences WHERE k=?1", [key], |r| r.get(0))
                .optional()
                .map_err(db_error)
        };
        let Some(raw) = read_pref("native_task_profiles")? else {
            return Ok(None);
        };
        if raw.len() > 1024 {
            return Err("无法读取任务模型绑定。".into());
        }
        let bindings: serde_json::Value =
            serde_json::from_str(&raw).map_err(|_| "无法解析任务模型绑定。".to_owned())?;
        let Some(id) = bindings.get("meeting_minutes").and_then(|v| v.as_str()) else {
            return Ok(None);
        };
        let Some(profiles_raw) = read_pref("local_profiles")? else {
            return Err("找不到已绑定的纪要模型方案。".into());
        };
        let profiles: Vec<serde_json::Value> =
            serde_json::from_str(&profiles_raw).map_err(|_| "无法解析本机模型方案。".to_owned())?;
        let Some(entry) = profiles
            .iter()
            .find(|p| p.get("id").and_then(|v| v.as_str()) == Some(id))
        else {
            return Err("找不到已绑定的纪要模型方案。".into());
        };
        let base_url = entry
            .get("base_url")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "纪要模型方案缺少服务地址。".to_owned())?;
        let model_name = entry
            .get("model_name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "纪要模型方案缺少模型名称。".to_owned())?;
        crate::inference::validate_base(base_url)?;
        if model_name.is_empty()
            || model_name.len() > 512
            || model_name.trim() != model_name
            || model_name.contains(char::is_control)
        {
            return Err("INVALID_TASK_MODEL_NAME".into());
        }
        Ok(Some(
            Receiver::new(crate::inference::Provider::Local, base_url, model_name).fingerprint(),
        ))
    }

    pub(crate) fn flush_pending_unresolved_clears_if_any(&self) -> Result<()> {
        if !self.has_pending_unresolved_clears() {
            return Ok(());
        }
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(db_error)?;
        let pinned_minutes = Self::pinned_minutes_fingerprint_in(&tx)?;
        let materialized =
            self.materialize_pending_unresolved_clears_in(&tx, pinned_minutes.as_deref())?;
        tx.commit().map_err(db_error)?;
        self.commit_materialized_unresolved_clears(&materialized);
        let _ = self.drain_durable_receiver_grant_revocations_idempotent();
        Ok(())
    }

    /// Ensure any in-memory pending unresolved clear is durably materialized BEFORE an
    /// ordinary standalone SQLite write (`set`, `rename`, `save_draft_with_taints`, `pin`,
    /// `archive`, `delete`, `begin_for`) commits (`R29-P1-01`). Safe no-op when called inside
    /// an existing transaction (which calls `materialize_pending_unresolved_clears_in` directly).
    pub(crate) fn ensure_pending_unresolved_clears_flushed(&self) -> Result<()> {
        if self.has_pending_unresolved_clears() && self.db.is_autocommit() {
            self.flush_pending_unresolved_clears_if_any()?;
        }
        Ok(())
    }

    pub(crate) fn is_grant_covered_by_durable_revocations_in(
        db: &Connection,
        fp: &str,
        grant_gen: u64,
    ) -> Result<bool> {
        let mut stmt = db
            .prepare(
                "SELECT kind, target_fp, keep_fps_json
                 FROM receiver_grant_revocations
                 WHERE cutoff_gen >= ?1",
            )
            .map_err(db_error)?;
        let rows = stmt
            .query_map([grant_gen as i64], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(db_error)?;
        for row in rows {
            let (kind, target_fp, keep_json) = row.map_err(db_error)?;
            match kind.as_str() {
                "for_fingerprint" => {
                    if target_fp == fp {
                        return Ok(true);
                    }
                }
                "all_except" => {
                    let Ok(keep_fps) = serde_json::from_str::<Vec<String>>(&keep_json) else {
                        // Fail closed on corrupted keep list!
                        return Ok(true);
                    };
                    if !keep_fps.iter().any(|k| k == fp) {
                        return Ok(true);
                    }
                }
                _ => return Ok(true),
            }
        }
        Ok(false)
    }

    pub(crate) fn has_effective_public_research_grant_in(
        db: &Connection,
        fp: &str,
    ) -> Result<bool> {
        let grant_gen: Option<i64> = db
            .query_row(
                "SELECT grant_gen FROM receiver_grants WHERE receiver_fingerprint=?1 AND category=?2",
                params![fp, DataCategory::PublicResearch.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        let Some(g) = grant_gen else {
            return Ok(false);
        };
        Ok(!Self::is_grant_covered_by_durable_revocations_in(
            db,
            fp,
            g.max(0) as u64,
        )?)
    }

    pub(crate) fn has_pending_durable_receiver_revocations(&self) -> Result<bool> {
        let count: i64 = self
            .db
            .query_row("SELECT COUNT(*) FROM receiver_grant_revocations", [], |r| {
                r.get(0)
            })
            .map_err(db_error)?;
        Ok(count > 0)
    }

    pub(crate) fn signal_revocation_epoch(&self) {
        self.revocation_epoch
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    /// Idempotently drain durable `receiver_grant_revocations` rows WITHOUT advancing
    /// `revocation_epoch` (`R26-P1-02`, `R26-P1-05`): deletes ONLY grants with
    /// `grant_gen <= cutoff_gen` (preserving newer explicit grants for the same receiver)
    /// and removes each satisfied obligation atomically.
    pub(crate) fn drain_durable_receiver_grant_revocations_idempotent(&self) -> Result<usize> {
        let rows: Vec<(i64, String, String, String, u64)> = {
            let mut stmt = self
                .db
                .prepare(
                    "SELECT id, kind, target_fp, keep_fps_json, cutoff_gen
                     FROM receiver_grant_revocations
                     ORDER BY id ASC",
                )
                .map_err(db_error)?;
            let iter = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?.max(0) as u64,
                    ))
                })
                .map_err(db_error)?;
            iter.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(db_error)?
        };
        let mut drained = 0usize;
        for (id, kind, target_fp, keep_json, cutoff_gen) in rows {
            let tx = self.db.unchecked_transaction().map_err(db_error)?;
            match kind.as_str() {
                "for_fingerprint" => {
                    tx.execute(
                        "DELETE FROM receiver_grants
                         WHERE receiver_fingerprint=?1 AND grant_gen<=?2",
                        params![&target_fp, cutoff_gen as i64],
                    )
                    .map_err(db_error)?;
                    let still_present: bool = tx
                        .query_row(
                            "SELECT EXISTS(
                                 SELECT 1 FROM receiver_grants
                                 WHERE receiver_fingerprint=?1 AND grant_gen<=?2
                             )",
                            params![&target_fp, cutoff_gen as i64],
                            |r| r.get(0),
                        )
                        .map_err(db_error)?;
                    if still_present {
                        return Err("未能持久化清除该接收方旧授权。".into());
                    }
                }
                "all_except" => {
                    let keep_fps: Vec<String> =
                        serde_json::from_str(&keep_json).unwrap_or_default();
                    let fps: Vec<String> = {
                        let mut stmt = tx
                            .prepare(
                                "SELECT DISTINCT receiver_fingerprint
                                 FROM receiver_grants
                                 WHERE grant_gen<=?1",
                            )
                            .map_err(db_error)?;
                        let iter = stmt
                            .query_map([cutoff_gen as i64], |r| r.get::<_, String>(0))
                            .map_err(db_error)?;
                        iter.collect::<rusqlite::Result<Vec<_>>>()
                            .map_err(db_error)?
                    };
                    for fp in fps {
                        if keep_fps.iter().any(|k| k == &fp) {
                            continue;
                        }
                        tx.execute(
                            "DELETE FROM receiver_grants
                             WHERE receiver_fingerprint=?1 AND grant_gen<=?2",
                            params![&fp, cutoff_gen as i64],
                        )
                        .map_err(db_error)?;
                        let still_present: bool = tx
                            .query_row(
                                "SELECT EXISTS(
                                     SELECT 1 FROM receiver_grants
                                     WHERE receiver_fingerprint=?1 AND grant_gen<=?2
                                 )",
                                params![&fp, cutoff_gen as i64],
                                |r| r.get(0),
                            )
                            .map_err(db_error)?;
                        if still_present {
                            return Err("未能持久化清除旧接收方授权。".into());
                        }
                    }
                }
                _ => {
                    tx.execute(
                        "DELETE FROM receiver_grants WHERE grant_gen<=?1",
                        [cutoff_gen as i64],
                    )
                    .map_err(db_error)?;
                }
            }
            tx.execute("DELETE FROM receiver_grant_revocations WHERE id=?1", [id])
                .map_err(db_error)?;
            tx.commit().map_err(db_error)?;
            // Clean up any matching in-memory scoped quarantine without touching unrelated or
            // unresolved (`cutoff_gen == None`) ones (`R28-P1-02`).
            self.scoped_revocation_quarantines.borrow_mut().retain(|q| {
                if q.cutoff_gen.is_none_or(|c| c > cutoff_gen) {
                    return true;
                }
                match kind.as_str() {
                    "for_fingerprint" => q.target_fp.as_deref() != Some(target_fp.as_str()),
                    "all_except" => {
                        let keep_fps: Vec<String> =
                            serde_json::from_str(&keep_json).unwrap_or_default();
                        q.target_fp.is_some() || q.keep_fps != keep_fps
                    }
                    _ => false,
                }
            });
            drained += 1;
        }
        Ok(drained)
    }

    /// Crash-safe deferred receiver-wide revocation WITHOUT bumping `revocation_epoch`
    /// (`R26-P1-04`, `R26-P1-05`, `R28-P1-03`): Phase 1 commits the durable revocation watermark
    /// at the exact original `cutoff_gen` (or allocates a fresh high-water cutoff when `None`)
    /// inside `BEGIN IMMEDIATE` and releases ONLY its own `quarantine_id`; Phase 2 performs
    /// best-effort physical deletion via `drain_durable_receiver_grant_revocations_idempotent` so
    /// even if `DELETE ON receiver_grants` is blocked, a crash can NEVER revive retired grants!
    pub(crate) fn persist_receiver_grant_revocation_idempotent(
        &self,
        target_fp: Option<&str>,
        keep_fps: &[String],
        cutoff_gen: Option<u64>,
        quarantine_id: Option<u64>,
    ) -> Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(db_error)?;
        let (kind, fp) = match target_fp {
            Some(fp) => ("for_fingerprint", fp),
            None => ("all_except", ""),
        };
        let effective_cutoff = Self::record_durable_receiver_revocation_at_cutoff_in(
            &tx,
            kind,
            fp,
            keep_fps,
            cutoff_gen,
            self.in_memory_grant_seq.get(),
        )?;
        tx.commit().map_err(db_error)?;
        self.in_memory_grant_seq
            .set(self.in_memory_grant_seq.get().max(effective_cutoff));
        if let Some(qid) = quarantine_id {
            self.scoped_revocation_quarantines
                .borrow_mut()
                .retain(|q| q.id != qid);
        }
        let _ = self.drain_durable_receiver_grant_revocations_idempotent();
        Ok(())
    }

    /// Crash-safe deferred chat-transition revocation (`R27-P1-02`, `R28-P1-01`, `R28-P1-02`,
    /// `R28-P1-03`): if this `quarantine_id` was ALREADY durably materialized against the
    /// pre-change Minutes binding by an intervening config/grant transaction, skips redundant
    /// re-evaluation against any newer binding; otherwise commits the durable watermark
    /// (`all_except` + `receiver_invalidation` + `desktop_receiver_epoch`) FIRST inside
    /// `BEGIN IMMEDIATE` before attempting best-effort physical deletion!
    pub(crate) fn persist_all_except_persisted_minutes_idempotent(
        &self,
        cutoff_gen: Option<u64>,
        quarantine_id: Option<u64>,
    ) -> Result<()> {
        if let Some(qid) = quarantine_id
            && !self
                .pending_unresolved_clears
                .borrow()
                .iter()
                .any(|e| e.quarantine_id == qid)
        {
            let _ = self.drain_durable_receiver_grant_revocations_idempotent();
            return Ok(());
        }
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(db_error)?;
        let keep_fps: Vec<String> = Self::pinned_minutes_fingerprint_in(&tx)?
            .into_iter()
            .collect();
        Self::invalidate_unbound_legacy_in(&tx)?;
        Self::bump_receiver_epoch_in(&tx)?;
        Self::record_receiver_invalidation_in(&tx)?;
        let effective_cutoff = Self::record_durable_receiver_revocation_at_cutoff_in(
            &tx,
            "all_except",
            "",
            &keep_fps,
            cutoff_gen,
            self.in_memory_grant_seq.get(),
        )?;
        tx.commit().map_err(db_error)?;
        self.in_memory_grant_seq
            .set(self.in_memory_grant_seq.get().max(effective_cutoff));
        if let Some(qid) = quarantine_id {
            self.pending_unresolved_clears
                .borrow_mut()
                .retain(|e| e.quarantine_id != qid);
            self.scoped_revocation_quarantines
                .borrow_mut()
                .retain(|q| q.id != qid);
        }
        let _ = self.drain_durable_receiver_grant_revocations_idempotent();
        Ok(())
    }

    /// Record a fail-closed in-memory scoped quarantine when SQLite was unavailable during
    /// `clear_connection()` (`R27-P1-02`, `R28-P1-01`, `R28-P1-02`), without double-bumping
    /// `revocation_epoch` (`R27-P1-03`). Uses `cutoff_gen = None` whenever SQLite cannot be
    /// queried reliably so even externally created higher-generation grants stay blocked until
    /// durable recovery!
    pub(crate) fn quarantine_all_except_unresolved_minutes(&self) -> (Option<u64>, u64) {
        let (seq, exact) = self.current_grant_seq_resolved();
        let cutoff = exact.then_some(seq);
        let qid = self.alloc_quarantine_id();
        self.scoped_revocation_quarantines
            .borrow_mut()
            .push(ScopedQuarantine {
                id: qid,
                target_fp: None,
                keep_fps: Vec::new(),
                cutoff_gen: cutoff,
            });
        self.pending_unresolved_clears
            .borrow_mut()
            .push(PendingUnresolvedClear {
                quarantine_id: qid,
                cutoff_gen: cutoff,
            });
        (cutoff, qid)
    }

    /// Atomically wipe stale `PREFERENCE_V2`/`PREFERENCE_V1` AND persist `sidepanel_emergency`
    /// whenever Sidepanel quarantine must survive restart (`R27-P1-04`), so clearing stale
    /// preferences can NEVER erase Sidepanel quarantine evidence before the durable marker is saved!
    #[cfg(feature = "native-runtime")]
    pub(crate) fn wipe_stale_research_prefs_atomic(
        &self,
        empty_v2_json: &str,
        persist_sidepanel_emergency: bool,
    ) -> Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(db_error)?;
        if persist_sidepanel_emergency {
            let now = chrono::Utc::now().timestamp_millis();
            let changed = tx
                .execute(
                    "INSERT OR REPLACE INTO research_revocations(scope, revoked_at) VALUES('sidepanel_emergency', ?)",
                    params![now],
                )
                .map_err(db_error)?;
            let present: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM research_revocations WHERE scope='sidepanel_emergency'",
                    [],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if changed != 1 || present == 0 {
                return Err("未能持久化侧边栏紧急隔离标记。".into());
            }
        }
        Self::write_pref_in(&tx, Self::RESEARCH_PREF_V2, empty_v2_json)?;
        Self::write_pref_in(&tx, Self::RESEARCH_PREF_V1, "off")?;
        tx.commit().map_err(db_error)?;
        Ok(())
    }

    pub(crate) fn receiver_grants(&self, receiver: &Receiver) -> Result<ReceiverGrants> {
        let fp = receiver.fingerprint();
        let mut stmt = self
            .db
            .prepare("SELECT category, grant_gen FROM receiver_grants WHERE receiver_fingerprint=?")
            .map_err(db_error)?;
        let rows = stmt
            .query_map([&fp], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u64))
            })
            .map_err(db_error)?;
        let quarantine = self.revocation_quarantine.borrow();
        let scoped = self.scoped_revocation_quarantines.borrow();
        let mut categories = BTreeSet::new();
        for row in rows {
            let (raw, grant_gen) = row.map_err(db_error)?;
            if let Some(cat) = DataCategory::from_str(&raw)
                && !quarantine.contains(&(fp.clone(), cat))
                && !scoped.iter().any(|q| q.covers(&fp, grant_gen))
                && !Self::is_grant_covered_by_durable_revocations_in(&self.db, &fp, grant_gen)?
            {
                categories.insert(cat);
            }
        }
        Ok(ReceiverGrants::for_receiver(receiver, categories))
    }

    pub(crate) fn grant_receiver_category(
        &self,
        receiver: &Receiver,
        category: DataCategory,
    ) -> Result<()> {
        // Existing callers explicitly refresh a single grant and its generation.
        self.write_receiver_grants(receiver, &[category], false)
    }

    /// Apply only the categories shown in a single receiver consent prompt.
    /// Existing effective grants keep their original generation and timestamp.
    pub(crate) fn grant_receiver_categories(
        &self,
        receiver: &Receiver,
        categories: &[DataCategory],
    ) -> Result<()> {
        self.write_receiver_grants(receiver, categories, true)
    }

    fn write_receiver_grants(
        &self,
        receiver: &Receiver,
        categories: &[DataCategory],
        only_missing: bool,
    ) -> Result<()> {
        if categories.is_empty() {
            return Ok(());
        }
        let fp = receiver.fingerprint();
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let pinned_minutes = Self::pinned_minutes_fingerprint_in(&tx)?;
        let materialized =
            self.materialize_pending_unresolved_clears_in(&tx, pinned_minutes.as_deref())?;
        let mut covered = if only_missing {
            self.receiver_grants(receiver)?.categories
        } else {
            BTreeSet::new()
        };
        let mut seq = self.in_memory_grant_seq.get();
        let mut inserted = Vec::new();
        for &category in categories {
            if !covered.insert(category) {
                continue;
            }
            seq = Self::next_grant_seq_in(&tx, seq)?;
            let changed = tx.execute(
                "INSERT OR REPLACE INTO receiver_grants(receiver_fingerprint, category, granted_at, grant_gen)
                 VALUES(?,?,?,?)",
                params![&fp, category.as_str(), chrono::Utc::now().timestamp_millis(), seq as i64],
            ).map_err(db_error)?;
            if changed != 1 {
                return Err("未能持久化接收方授权。".into());
            }
            inserted.push((category, seq));
        }
        // Verify after the last write. A trigger on a later insert may have
        // removed an earlier row. Nothing in memory changes before COMMIT.
        for &(category, generation) in &inserted {
            let persisted: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM receiver_grants WHERE receiver_fingerprint=? AND category=? AND grant_gen=?)",
                params![&fp, category.as_str(), generation as i64],
                |r| r.get(0),
            ).map_err(db_error)?;
            if !persisted {
                return Err("接收方授权持久化校验失败。".into());
            }
        }
        tx.commit().map_err(db_error)?;
        self.commit_materialized_unresolved_clears(&materialized);
        self.in_memory_grant_seq
            .set(self.in_memory_grant_seq.get().max(seq));
        let mut quarantine = self.revocation_quarantine.borrow_mut();
        for (category, _) in inserted {
            quarantine.remove(&(fp.clone(), category));
        }
        Ok(())
    }

    pub(crate) fn receiver_revocation_watch(
        &self,
    ) -> (std::sync::Arc<std::sync::atomic::AtomicU64>, u64) {
        (
            std::sync::Arc::clone(&self.revocation_epoch),
            self.revocation_epoch
                .load(std::sync::atomic::Ordering::Acquire),
        )
    }

    pub(crate) fn missing_receiver_categories(
        &self,
        receiver: &Receiver,
        taints: &TaintSet,
        includes_visual: bool,
    ) -> Result<Vec<DataCategory>> {
        let grants = self.receiver_grants(receiver)?;
        let mut required = taints.required_categories();
        if includes_visual && !required.contains(&DataCategory::VisualFrames) {
            required.push(DataCategory::VisualFrames);
        }
        Ok(required
            .into_iter()
            .filter(|cat| !grants.permits_category(receiver, *cat))
            .collect())
    }

    #[cfg(test)]
    pub(crate) fn revocation_epoch_value_for_test(&self) -> u64 {
        self.revocation_epoch
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn revoke_receiver_category(
        &self,
        receiver: &Receiver,
        category: DataCategory,
    ) -> Result<()> {
        // Invalidate the revocation epoch ONCE at the initial revocation signal BEFORE
        // potentially blocking SQLite I/O (`R12-P0-02`). Deferred persistence retries call
        // `persist_receiver_category_revocation_idempotent` so unrelated subsequently
        // authorized jobs are NEVER cancelled (`R13-P1-08`)!
        self.revocation_epoch
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        self.persist_receiver_category_revocation_idempotent(receiver, category)
    }

    /// Idempotent SQLite persistence replay for an already-signalled category revocation
    /// (`R13-P1-08`): preserves `revocation_epoch` for unrelated newly authorized receivers.
    pub(crate) fn persist_receiver_category_revocation_idempotent(
        &self,
        receiver: &Receiver,
        category: DataCategory,
    ) -> Result<()> {
        let fp = receiver.fingerprint();
        let res = (|| -> Result<()> {
            let tx = self.db.unchecked_transaction().map_err(db_error)?;
            tx.execute(
                "DELETE FROM receiver_grants WHERE receiver_fingerprint=? AND category=?",
                params![&fp, category.as_str()],
            )
            .map_err(db_error)?;
            let still_present: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM receiver_grants WHERE receiver_fingerprint=? AND category=?)",
                    params![&fp, category.as_str()],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if still_present {
                return Err("未能持久化撤销接收方授权，已阻止后续外发。".into());
            }
            tx.commit().map_err(db_error)?;
            Ok(())
        })();
        if res.is_err() {
            // Quarantine the revoked category in-memory so subsequent requests
            // stay blocked even when SQLite ignored the DELETE (P0-09A).
            self.revocation_quarantine
                .borrow_mut()
                .insert((fp, category));
        } else {
            self.revocation_quarantine
                .borrow_mut()
                .remove(&(fp, category));
        }
        res
    }

    #[allow(dead_code)]
    pub(crate) fn revoke_receiver_grants_for(&self, receiver: &Receiver) -> Result<()> {
        self.revoke_receiver_grants_for_fingerprint(&receiver.fingerprint())
            .map_err(|(e, _, _)| e)
    }

    pub(crate) fn revoke_receiver_grants_for_fingerprint_with_signal(
        &self,
        fp: &str,
        signal_epoch: bool,
    ) -> std::result::Result<(), (String, Option<u64>, u64)> {
        if signal_epoch {
            self.revocation_epoch
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        let (seq, exact) = self.current_grant_seq_resolved();
        let cutoff = exact.then_some(seq);
        let res = self.persist_receiver_grant_revocation_idempotent(Some(fp), &[], cutoff, None);
        if let Err(err) = res {
            let qid = self.alloc_quarantine_id();
            self.scoped_revocation_quarantines
                .borrow_mut()
                .push(ScopedQuarantine {
                    id: qid,
                    target_fp: Some(fp.to_owned()),
                    keep_fps: Vec::new(),
                    cutoff_gen: cutoff,
                });
            return Err((err, cutoff, qid));
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub(crate) fn revoke_receiver_grants_for_fingerprint(
        &self,
        fp: &str,
    ) -> std::result::Result<(), (String, Option<u64>, u64)> {
        self.revoke_receiver_grants_for_fingerprint_with_signal(fp, true)
    }

    #[allow(dead_code)]
    pub(crate) fn revoke_receiver_grants_except(
        &self,
        keep_fps: &[String],
    ) -> std::result::Result<(), (String, Option<u64>, u64)> {
        self.revoke_receiver_grants_except_with_signal(keep_fps, true)
    }

    #[allow(dead_code)]
    pub(crate) fn revoke_receiver_grants_except_with_signal(
        &self,
        keep_fps: &[String],
        signal_epoch: bool,
    ) -> std::result::Result<(), (String, Option<u64>, u64)> {
        if keep_fps.is_empty() {
            return self.revoke_all_receiver_grants_scoped_with_signal(signal_epoch);
        }
        if signal_epoch {
            self.revocation_epoch
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        let (seq, exact) = self.current_grant_seq_resolved();
        let cutoff = exact.then_some(seq);
        let res = self.persist_receiver_grant_revocation_idempotent(None, keep_fps, cutoff, None);
        if let Err(err) = res {
            let qid = self.alloc_quarantine_id();
            self.scoped_revocation_quarantines
                .borrow_mut()
                .push(ScopedQuarantine {
                    id: qid,
                    target_fp: None,
                    keep_fps: keep_fps.to_vec(),
                    cutoff_gen: cutoff,
                });
            return Err((err, cutoff, qid));
        }
        Ok(())
    }

    fn revoke_all_receiver_grants_scoped_with_signal(
        &self,
        signal_epoch: bool,
    ) -> std::result::Result<(), (String, Option<u64>, u64)> {
        if signal_epoch {
            self.revocation_epoch
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        let (seq, exact) = self.current_grant_seq_resolved();
        let cutoff = exact.then_some(seq);
        let res = self.persist_receiver_grant_revocation_idempotent(None, &[], cutoff, None);
        if let Err(err) = res {
            let qid = self.alloc_quarantine_id();
            self.scoped_revocation_quarantines
                .borrow_mut()
                .push(ScopedQuarantine {
                    id: qid,
                    target_fp: None,
                    keep_fps: Vec::new(),
                    cutoff_gen: cutoff,
                });
            return Err((err, cutoff, qid));
        }
        if let Some(c) = cutoff {
            self.scoped_revocation_quarantines
                .borrow_mut()
                .retain(|q| q.cutoff_gen.is_none_or(|qc| qc > c));
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub(crate) fn revoke_all_receiver_grants(&self) -> Result<()> {
        self.revoke_all_receiver_grants_scoped_with_signal(true)
            .map_err(|(e, _, _)| e)
    }

    pub(crate) fn draft_taints_for(&self, thread: i64) -> Result<TaintSet> {
        let mask: Option<i64> = self
            .db
            .query_row(
                "SELECT mask FROM draft_taints WHERE thread=?",
                [thread],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(bits) = mask {
            return Ok(TaintSet::from_db(Some(bits)));
        }
        // Fail closed for pre-upgrade non-empty drafts lacking a provenance row.
        let has_nonempty_draft: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM drafts WHERE thread=? AND body<>'')",
                [thread],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        Ok(if has_nonempty_draft {
            TaintSet::unknown_legacy()
        } else {
            TaintSet::public()
        })
    }

    pub(crate) fn draft_taints(&self) -> Result<TaintSet> {
        self.draft_taints_for(self.selected)
    }

    pub(crate) fn mark_draft_taints_for(&self, thread: i64, extra: &TaintSet) -> Result<()> {
        if extra.is_public() {
            return Ok(());
        }
        self.ensure_pending_unresolved_clears_flushed()?;
        let mut current = self.draft_taints_for(thread)?;
        current.union_with(extra);
        let changed = self
            .db
            .execute(
                "INSERT OR REPLACE INTO draft_taints(thread, mask) VALUES(?, ?)",
                params![thread, current.to_mask()],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err("未能持久化草稿来源分类。".into());
        }
        let persisted: Option<i64> = self
            .db
            .query_row(
                "SELECT mask FROM draft_taints WHERE thread=?",
                [thread],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if persisted != Some(current.to_mask()) {
            return Err("草稿来源分类持久化校验失败。".into());
        }
        Ok(())
    }

    /// Merge and durably persist additional taint classes onto the active
    /// assistant line of `public_thread` (used when derived reads such as
    /// `search_threads` return snippets from other threads — R3-P0-03).
    #[cfg(feature = "native-runtime")]
    pub(crate) fn add_active_line_taints_for_thread(
        &self,
        public_thread: &str,
        extra: &TaintSet,
    ) -> Result<()> {
        if extra.is_public() {
            return Ok(());
        }
        self.ensure_pending_unresolved_clears_flushed()?;
        let thread_row = self.host_id(public_thread, false)?;
        let line: i64 = self
            .runs
            .iter()
            .find(|r| r.thread == thread_row)
            .map(|r| r.row)
            .ok_or("未找到对应对话的活跃回复行，无法持久化来源分类。")?;
        merge_line_taint(&self.db, line, extra)?;
        Ok(())
    }

    /// Compute the fail-closed taint union across ALL lines in `thread`
    /// (missing `line_taints` rows default to `UnknownLegacy`).
    pub(crate) fn thread_taint_union(&self, thread: i64) -> Result<TaintSet> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT lt.mask FROM lines l LEFT JOIN line_taints lt ON lt.line=l.id
                 WHERE l.thread=?",
            )
            .map_err(db_error)?;
        let mut union = TaintSet::public();
        let rows = stmt
            .query_map([thread], |r| r.get::<_, Option<i64>>(0))
            .map_err(db_error)?;
        for row in rows {
            union.union_with(&TaintSet::from_db(row.map_err(db_error)?));
        }
        // Preserve derived-title provenance independently of subsequent line edits
        // or replacements (`R58-P0-01`).
        let title_mask: Option<i64> = self
            .db
            .query_row(
                "SELECT mask FROM thread_title_taints WHERE thread=?",
                [thread],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(mask) = title_mask {
            union.union_with(&TaintSet::from_db(Some(mask)));
        }
        Ok(union)
    }

    pub(crate) fn merge_thread_title_taint(
        conn: &Connection,
        thread: i64,
        taints: &TaintSet,
    ) -> Result<()> {
        let mask = taints.to_mask();
        if mask == 0 {
            return Ok(());
        }
        let existing: Option<i64> = conn
            .query_row(
                "SELECT mask FROM thread_title_taints WHERE thread=?",
                [thread],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        let mut combined = existing
            .map(|m| TaintSet::from_db(Some(m)))
            .unwrap_or_else(TaintSet::public);
        combined.union_with(taints);
        conn.execute(
            "INSERT INTO thread_title_taints(thread, mask) VALUES(?1, ?2)
             ON CONFLICT(thread) DO UPDATE SET mask = excluded.mask",
            params![thread, combined.to_mask()],
        )
        .map_err(db_error)?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn clear_line_taints_for_test(&self, thread: i64) -> Result<()> {
        self.db
            .execute(
                "UPDATE line_taints SET mask=0 WHERE line IN (SELECT id FROM lines WHERE thread=?)",
                [thread],
            )
            .map_err(db_error)?;
        Ok(())
    }

    /// Compute the provenance union of the turn currently producing a durable
    /// artifact (`R23-P0-02`, `R23-P0-03`): includes the active assistant line,
    /// its paired user prompt, and all completed assistant/user history lines,
    /// while falling back to `thread_taint_union` when no run is active.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn producing_turn_taints(&self, thread: i64) -> Result<TaintSet> {
        if let Some(run) = self.runs.iter().find(|r| r.thread == thread) {
            let mut union = read_line_taint(&self.db, run.row)?;
            let prev_user: Option<Option<i64>> = self
                .db
                .query_row(
                    "SELECT lt.mask FROM lines l LEFT JOIN line_taints lt ON lt.line=l.id
                     WHERE l.thread=?1 AND l.id<?2 AND l.user=1 ORDER BY l.id DESC LIMIT 1",
                    params![thread, run.row],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db_error)?;
            if let Some(mask) = prev_user {
                union.union_with(&TaintSet::from_db(mask));
            }
            let mut stmt = self
                .db
                .prepare(
                    "SELECT lt.mask FROM lines l LEFT JOIN line_taints lt ON lt.line=l.id
                     WHERE l.thread=?1 AND l.user=0 AND l.state=''",
                )
                .map_err(db_error)?;
            let rows = stmt
                .query_map([thread], |r| r.get::<_, Option<i64>>(0))
                .map_err(db_error)?;
            for row in rows {
                union.union_with(&TaintSet::from_db(row.map_err(db_error)?));
            }
            return Ok(union);
        }
        self.thread_taint_union(thread)
    }

    /// Enforce per-category disclosure authorization for ANY receiver (including
    /// `Provider::Local` loopback gateways, which may forward upstream).
    pub(crate) fn check_receiver_disclosure(
        &self,
        receiver: &Receiver,
        taints: &TaintSet,
        visual_frames: bool,
    ) -> std::result::Result<(), &'static str> {
        if taints.is_public() && !visual_frames {
            return Ok(());
        }
        let grants = self
            .receiver_grants(receiver)
            .map_err(|_| "读取接收方授权失败，已阻止外发。")?;
        if let Err(missing) = grants.permits_taints(receiver, taints) {
            return Err(match missing {
                TaintClass::PrivateLocal => {
                    "当前模型接收方尚未授权「本机文件与资料外发」。如需发送，请到「设置 → 浏览器扩展 → 本机文件外发」核对接收方并授权，再回来重试。"
                }
                TaintClass::LoggedInChrome => {
                    "当前模型接收方尚未授权「已登录 Chrome 页面内容外发」，请在设置中为该接收方单独授权后重试。"
                }
                TaintClass::TabMetadata => {
                    "当前模型接收方尚未授权「浏览器标签标题与站点外发」，请在设置中为该接收方单独授权后重试。"
                }
                TaintClass::VisualFrames => {
                    "当前模型接收方尚未授权「视觉画面与截图外发」，请在设置中为该接收方单独授权后重试。"
                }
                TaintClass::UnknownLegacy => LEGACY_HISTORY_NOTICE,
            });
        }
        if visual_frames && !grants.permits_category(receiver, DataCategory::VisualFrames) {
            return Err(
                "当前模型接收方尚未授权「视觉画面与截图外发」，请在设置中为该接收方单独授权后重试。",
            );
        }
        Ok(())
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn record_fleet_suggestion(
        &self,
        public_id: &str,
        taints: &TaintSet,
        subtasks: &[String],
    ) -> Result<()> {
        let existing: Option<(i64, String, bool)> = self
            .db
            .query_row(
                "SELECT mask, subtasks, evicted FROM fleet_suggestions WHERE thread_id=?",
                [public_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)),
            )
            .optional()
            .map_err(db_error)?;
        let (mut combined, mut merged_subtasks, mut evicted) = match existing {
            Some((m, raw, ev)) => match serde_json::from_str::<Vec<String>>(&raw) {
                Ok(tasks) => (TaintSet::from_db(Some(m)), tasks, ev),
                Err(_) => (TaintSet::from_db(Some(m)), Vec::new(), true),
            },
            None => (TaintSet::default(), Vec::new(), false),
        };
        combined.union_with(taints);
        combined.insert(TaintClass::PrivateLocal);
        for task in subtasks {
            let trimmed = task.trim();
            if !trimmed.is_empty() && !merged_subtasks.iter().any(|prev| prev == trimmed) {
                merged_subtasks.push(trimmed.to_owned());
            }
        }
        if merged_subtasks.len() > 64 {
            let drop_count = merged_subtasks.len() - 64;
            merged_subtasks.drain(..drop_count);
            evicted = true;
        }
        let mask = combined.to_mask();
        let subtasks_json =
            serde_json::to_string(&merged_subtasks).map_err(|_| "序列化子任务失败")?;
        let now = chrono::Utc::now().timestamp_millis();
        let changed = self
            .db
            .execute(
                "INSERT OR REPLACE INTO fleet_suggestions(thread_id, mask, subtasks, updated_at, evicted)
                 VALUES(?, ?, ?, ?, ?)",
                params![public_id, mask, subtasks_json, now, i64::from(evicted)],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err("未能持久化协作建议来源分类。".into());
        }
        Ok(())
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn fleet_suggestion_provenance(
        &self,
        public_id: &str,
        body: &str,
    ) -> Result<Option<TaintSet>> {
        let looks_like_acceptance = body.contains("同意多路并行")
            || body.contains("按并行协作计划")
            || (body.contains("分派给 worker 执行") && body.contains("spawn_worker"));
        let row: Option<(i64, String, bool)> = self
            .db
            .query_row(
                "SELECT mask, subtasks, evicted FROM fleet_suggestions WHERE thread_id=?",
                [public_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)),
            )
            .optional()
            .map_err(db_error)?;
        if let Some((mask, subtasks_raw, evicted)) = row {
            let (subtasks, malformed) = match serde_json::from_str::<Vec<String>>(&subtasks_raw) {
                Ok(tasks) => (tasks, false),
                Err(_) => (Vec::new(), true),
            };
            // Once a thread overflows the 64-subtask recognition cache (`evicted == true`)
            // or its stored subtasks fail structural decoding, fail closed by applying the
            // accumulated suggestion provenance to follow-up messages (R8-P0-06, R10-P1-05).
            if evicted
                || malformed
                || looks_like_acceptance
                || subtasks
                    .iter()
                    .any(|task| !task.is_empty() && body.contains(task.as_str()))
            {
                let mut t = TaintSet::from_db(Some(mask));
                t.insert(TaintClass::PrivateLocal);
                return Ok(Some(t));
            }
        }
        if looks_like_acceptance {
            // Even if the suggestion row was evicted or host restarted without
            // an exact record, conservatively bind recognized derived Fleet
            // acceptance messages to PrivateLocal ∪ thread history taints (R6-P0-01).
            let mut t = TaintSet::singleton(TaintClass::PrivateLocal);
            if let Ok(thread_row) = self.host_id(public_id, false) {
                t.union_with(&self.thread_taint_union(thread_row)?);
            }
            return Ok(Some(t));
        }
        Ok(None)
    }

    pub(crate) fn job_taints(&self, job: u64) -> Result<TaintSet> {
        let mask: Option<i64> = self
            .db
            .query_row(
                "SELECT mask FROM job_taints WHERE job=?",
                [job as i64],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        match mask {
            Some(m) => {
                let mut t = TaintSet::from_db(Some(m));
                t.insert(TaintClass::PrivateLocal);
                Ok(t)
            }
            None => {
                // Pre-upgrade or unattributed meeting job lacks recorded source
                // provenance: fail closed with PrivateLocal | UnknownLegacy (R7-P0-02).
                let mut t = TaintSet::singleton(TaintClass::PrivateLocal);
                t.insert(TaintClass::UnknownLegacy);
                Ok(t)
            }
        }
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn record_research_revocation(&self) -> Result<()> {
        let now = chrono::Utc::now().timestamp_millis();
        let changed = self
            .db
            .execute(
                "INSERT OR REPLACE INTO research_revocations(scope, revoked_at) VALUES('global', ?)",
                params![now],
            )
            .map_err(db_error)?;
        if changed != 1 || !self.is_research_revoked()? {
            return Err("未能持久化公开研究撤销标记。".into());
        }
        Ok(())
    }

    #[cfg(all(test, feature = "native-runtime"))]
    pub(crate) fn clear_research_revocation(&self) -> Result<()> {
        self.db
            .execute("DELETE FROM research_revocations WHERE scope='global'", [])
            .map_err(db_error)?;
        if self.is_research_revoked()? {
            return Err("未能清除公开研究撤销标记。".into());
        }
        Ok(())
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn is_research_revoked(&self) -> Result<bool> {
        let count: i64 = self
            .db
            .query_row(
                "SELECT COUNT(*) FROM research_revocations WHERE scope='global'",
                [],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        Ok(count > 0)
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn record_sidepanel_emergency_suspension(&self) -> Result<()> {
        let now = chrono::Utc::now().timestamp_millis();
        let changed = self
            .db
            .execute(
                "INSERT OR REPLACE INTO research_revocations(scope, revoked_at) VALUES('sidepanel_emergency', ?)",
                params![now],
            )
            .map_err(db_error)?;
        if changed != 1 || !self.is_sidepanel_emergency_suspended()? {
            return Err("未能持久化侧边栏紧急隔离标记。".into());
        }
        Ok(())
    }

    pub(crate) const RECEIVER_EPOCH_PREF: &'static str = "desktop_receiver_epoch";

    pub(crate) const CONSENT_EPOCH_PREF: &'static str = "desktop_research_consent_epoch";

    #[cfg(feature = "native-runtime")]
    pub(crate) fn receiver_epoch(&self) -> Result<u64> {
        let raw = self.get(Self::RECEIVER_EPOCH_PREF)?;
        Ok(raw
            .as_deref()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0))
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn research_consent_epoch(&self) -> Result<u64> {
        let raw = self.get(Self::CONSENT_EPOCH_PREF)?;
        Ok(raw
            .as_deref()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0))
    }

    pub(crate) fn bump_receiver_epoch_in(db: &Connection) -> Result<u64> {
        let next = Self::pref_u64_in(db, Self::RECEIVER_EPOCH_PREF)?.saturating_add(1);
        Self::write_pref_in(db, Self::RECEIVER_EPOCH_PREF, &next.to_string())?;
        Ok(next)
    }

    pub(crate) fn record_receiver_invalidation_in(db: &Connection) -> Result<()> {
        let now = chrono::Utc::now().timestamp_millis();
        let changed = db
            .execute(
                "INSERT OR REPLACE INTO research_revocations(scope, revoked_at) VALUES('receiver_invalidation', ?)",
                params![now],
            )
            .map_err(db_error)?;
        let present: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM research_revocations WHERE scope='receiver_invalidation'",
                [],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if changed != 1 || present == 0 {
            return Err("未能持久化接收方变更失效标记。".into());
        }
        Ok(())
    }

    /// Atomically commit a chat-receiver transition invalidation record (`R26-P1-01`, `R26-P1-02`,
    /// `R26-P1-03`, `R28-P1-04`) inside ONE `BEGIN IMMEDIATE` transaction across ALL feature builds:
    /// reads the retained pinned minutes binding directly inside the transaction (failing closed
    /// on lookup error instead of guessing `None`), materializes any outstanding unresolved clears,
    /// bumps `desktop_receiver_epoch`, records `receiver_invalidation`, and writes a durable
    /// `receiver_grant_revocations(all_except, keep=[pinned_minutes])` watermark.
    pub(crate) fn record_chat_receiver_transition_atomic(&self) -> Result<u64> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(db_error)?;
        let pinned_minutes = Self::pinned_minutes_fingerprint_in(&tx)?;
        let materialized =
            self.materialize_pending_unresolved_clears_in(&tx, pinned_minutes.as_deref())?;
        Self::invalidate_unbound_legacy_in(&tx)?;
        Self::bump_receiver_epoch_in(&tx)?;
        Self::record_receiver_invalidation_in(&tx)?;
        let keep: Vec<String> = pinned_minutes.into_iter().collect();
        let cutoff = Self::record_durable_receiver_revocation_in(
            &tx,
            "all_except",
            "",
            &keep,
            self.in_memory_grant_seq.get(),
        )?;
        tx.commit().map_err(db_error)?;
        self.commit_materialized_unresolved_clears(&materialized);
        self.in_memory_grant_seq
            .set(self.in_memory_grant_seq.get().max(cutoff));
        Ok(cutoff)
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn bump_receiver_epoch(&self) -> Result<u64> {
        Self::bump_receiver_epoch_in(&self.db)
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn record_receiver_invalidation(&self) -> Result<()> {
        Self::record_receiver_invalidation_in(&self.db)
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn is_receiver_invalidated(&self) -> Result<bool> {
        let count: i64 = self
            .db
            .query_row(
                "SELECT COUNT(*) FROM research_revocations WHERE scope='receiver_invalidation'",
                [],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        Ok(count > 0)
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn is_sidepanel_emergency_suspended(&self) -> Result<bool> {
        let count: i64 = self
            .db
            .query_row(
                "SELECT COUNT(*) FROM research_revocations WHERE scope='sidepanel_emergency'",
                [],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        Ok(count > 0)
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn grant_public_research_for_fingerprint(&self, fingerprint: &str) -> Result<()> {
        let now = chrono::Utc::now().timestamp_millis();
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let pinned_minutes = Self::pinned_minutes_fingerprint_in(&tx)?;
        let materialized =
            self.materialize_pending_unresolved_clears_in(&tx, pinned_minutes.as_deref())?;
        let new_gen = Self::next_grant_seq_in(&tx, self.in_memory_grant_seq.get())?;
        let changed = tx
            .execute(
                "INSERT OR REPLACE INTO receiver_grants(receiver_fingerprint, category, granted_at, grant_gen)
                 VALUES(?, ?, ?, ?)",
                params![
                    fingerprint,
                    DataCategory::PublicResearch.as_str(),
                    now,
                    new_gen as i64
                ],
            )
            .map_err(db_error)?;
        let persisted: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM receiver_grants WHERE receiver_fingerprint=? AND category=? AND grant_gen=?)",
                params![fingerprint, DataCategory::PublicResearch.as_str(), new_gen as i64],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if changed != 1 || !persisted {
            return Err("未能持久化公开研究接收方授权。".into());
        }
        tx.commit().map_err(db_error)?;
        self.commit_materialized_unresolved_clears(&materialized);
        self.in_memory_grant_seq
            .set(self.in_memory_grant_seq.get().max(new_gen));
        self.revocation_quarantine
            .borrow_mut()
            .remove(&(fingerprint.to_owned(), DataCategory::PublicResearch));
        Ok(())
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn revoke_all_public_research_grants(&self) -> Result<()> {
        self.db
            .execute(
                "DELETE FROM receiver_grants WHERE category=?",
                [DataCategory::PublicResearch.as_str()],
            )
            .map_err(db_error)?;
        let remaining: i64 = self
            .db
            .query_row(
                "SELECT COUNT(*) FROM receiver_grants WHERE category=?",
                [DataCategory::PublicResearch.as_str()],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if remaining != 0 {
            return Err("未能撤销公开研究接收方授权。".into());
        }
        Ok(())
    }

    /// Unified atomic `BEGIN IMMEDIATE` transaction for BOTH ordinary restrictive saves AND
    /// shutdown drain (`R20-P1-01`, `R20-P1-03`, `R21-P1-01`, `R21-P1-03`):
    /// - Checks `research_revocations(scope='global')` AND `receiver_grants` INSIDE ONE
    ///   `BEGIN IMMEDIATE` transaction (zero TOCTOU window, NEVER executes `INSERT OR REPLACE`
    ///   into `receiver_grants`, and NEVER lets a stale pre-transaction read clear a newer global
    ///   revocation!).
    /// - Distinguishes read/lookup errors (`LookupFailed`, preserving surviving pending scope per
    ///   `R15-P1-04`) from write/lock errors (`WriteFailed`).
    /// - Atomically persists `scope='sidepanel_emergency'` whenever required (including when
    ///   falling back to empty consent on a request that still preserved Sidepanel!).
    ///
    /// Returns `Ok(true)` if `surviving_prefs` were committed with an already-existing grant, or
    /// `Ok(false)` if the transaction atomically fell back to `fallback_empty_prefs`.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn save_restrictive_consent_atomic(
        &self,
        surviving_prefs: &[(&str, &str)],
        fallback_empty_prefs: &[(&str, &str)],
        surviving_fp: Option<&str>,
        preserve_sidepanel_emergency_on_surviving: bool,
        preserve_sidepanel_emergency_on_fallback: bool,
    ) -> std::result::Result<bool, RestrictiveSaveError> {
        #[cfg(test)]
        {
            let hook = self.before_restrictive_tx_hook.borrow_mut().take();
            if let Some(mut f) = hook {
                f();
            }
        }
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(|e| RestrictiveSaveError::WriteFailed {
            reason: db_error(e),
            confirmed_fallback: false,
        })?;
        // Short-circuit IMMEDIATELY on conclusive revocation, missing/superseded grant, or
        // receiver-epoch mismatch (`R26-P1-06`): a subsequent lookup failure MUST NEVER discard
        // already-established conclusive revocation evidence!
        let keep_surviving = if let Some(fp) = surviving_fp {
            let mut lookup_err: Option<String> = None;
            let mut conclusively_revoked = false;
            match tx.query_row(
                "SELECT COUNT(*) FROM research_revocations WHERE scope IN ('global', 'receiver_invalidation')",
                [],
                |r| r.get::<_, i64>(0),
            ) {
                Ok(n) if n > 0 => conclusively_revoked = true,
                Ok(_) => {}
                Err(e) => lookup_err = Some(db_error(e)),
            }
            if !conclusively_revoked {
                match Self::has_effective_public_research_grant_in(&tx, fp) {
                    Ok(false) => conclusively_revoked = true,
                    Ok(true) => {}
                    Err(e) => {
                        if lookup_err.is_none() {
                            lookup_err = Some(e);
                        }
                    }
                }
            }
            if !conclusively_revoked {
                match (
                    Self::pref_u64_in(&tx, Self::RECEIVER_EPOCH_PREF),
                    Self::pref_u64_in(&tx, Self::CONSENT_EPOCH_PREF),
                ) {
                    (Ok(rec_epoch), Ok(con_epoch)) => {
                        if rec_epoch != con_epoch {
                            conclusively_revoked = true;
                        }
                    }
                    (Err(e), _) | (_, Err(e)) => {
                        if lookup_err.is_none() {
                            lookup_err = Some(e);
                        }
                    }
                }
            }
            if conclusively_revoked {
                false
            } else if let Some(e) = lookup_err {
                return Err(RestrictiveSaveError::LookupFailed(e));
            } else {
                true
            }
        } else {
            false
        };
        let confirmed_fallback = surviving_fp.is_some() && !keep_surviving;
        let write_err = |reason: String| RestrictiveSaveError::WriteFailed {
            reason,
            confirmed_fallback,
        };
        let (prefs, set_sidepanel_emergency) = if keep_surviving {
            (surviving_prefs, preserve_sidepanel_emergency_on_surviving)
        } else {
            (
                fallback_empty_prefs,
                preserve_sidepanel_emergency_on_fallback,
            )
        };
        for (k, v) in prefs {
            Self::write_pref_in(&tx, k, v).map_err(&write_err)?;
        }
        if !keep_surviving {
            tx.execute(
                "DELETE FROM receiver_grants WHERE category=?1",
                [DataCategory::PublicResearch.as_str()],
            )
            .map_err(|e| write_err(db_error(e)))?;
            let remaining: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM receiver_grants WHERE category=?1",
                    [DataCategory::PublicResearch.as_str()],
                    |r| r.get(0),
                )
                .map_err(|e| write_err(db_error(e)))?;
            if remaining != 0 {
                return Err(write_err("未能撤销公开研究接收方授权。".into()));
            }
        }
        tx.execute(
            "DELETE FROM research_revocations WHERE scope IN ('global', 'receiver_invalidation')",
            [],
        )
        .map_err(|e| write_err(db_error(e)))?;
        let revoked_remaining: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM research_revocations WHERE scope IN ('global', 'receiver_invalidation')",
                [],
                |r| r.get(0),
            )
            .map_err(|e| write_err(db_error(e)))?;
        if revoked_remaining != 0 {
            return Err(write_err("未能清除公开研究撤销标记。".into()));
        }
        if set_sidepanel_emergency {
            let now = chrono::Utc::now().timestamp_millis();
            let changed = tx
                .execute(
                    "INSERT OR REPLACE INTO research_revocations(scope, revoked_at) VALUES('sidepanel_emergency', ?)",
                    params![now],
                )
                .map_err(|e| write_err(db_error(e)))?;
            let present: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM research_revocations WHERE scope='sidepanel_emergency'",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| write_err(db_error(e)))?;
            if changed != 1 || present == 0 {
                return Err(write_err("未能持久化侧边栏紧急隔离标记。".into()));
            }
        }
        tx.commit().map_err(|e| write_err(db_error(e)))?;
        Ok(keep_surviving)
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn save_research_consent_atomic_full(
        &self,
        prefs: &[(&str, &str)],
        grant_op: ReceiverGrantOp<'_>,
        clear_global_revocation: bool,
        sidepanel_emergency_op: SidepanelEmergencyOp,
    ) -> Result<()> {
        // Perform the complete preference, grant retention/verification/revocation, global
        // revocation-marker cleanup, and durable Sidepanel emergency suspension state inside
        // ONE rollback-capable `BEGIN IMMEDIATE` transaction (`R12-P1-03`, `R18-P1-06`,
        // `R19-P1-02`, `R19-P1-03`):
        // - `ReceiverGrantOp::RequireExisting(fp)` verifies an independently established
        //   durable receiver grant without ever minting one during provider/proxy-only edits!
        // - `SidepanelEmergencyOp::Set` persists Sidepanel emergency suspension across automatic
        //   deferred repair and restart until explicitly resolved by the user!
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(db_error)?;
        let pinned_minutes = Self::pinned_minutes_fingerprint_in(&tx)?;
        let materialized =
            self.materialize_pending_unresolved_clears_in(&tx, pinned_minutes.as_deref())?;
        for (k, v) in prefs {
            Self::write_pref_in(&tx, k, v)?;
        }
        let mut granted_new_gen: Option<(String, u64)> = None;
        match grant_op {
            ReceiverGrantOp::GrantOrKeep(fp) => {
                tx.execute(
                    "DELETE FROM receiver_grants WHERE category=?1 AND receiver_fingerprint<>?2",
                    params![DataCategory::PublicResearch.as_str(), fp],
                )
                .map_err(db_error)?;
                let new_gen = Self::next_grant_seq_in(&tx, self.in_memory_grant_seq.get())?;
                let now = chrono::Utc::now().timestamp_millis();
                let changed = tx
                    .execute(
                        "INSERT OR REPLACE INTO receiver_grants(receiver_fingerprint, category, granted_at, grant_gen)
                         VALUES(?1, ?2, ?3, ?4)",
                        params![fp, DataCategory::PublicResearch.as_str(), now, new_gen as i64],
                    )
                    .map_err(db_error)?;
                let present: i64 = tx
                    .query_row(
                        "SELECT COUNT(*) FROM receiver_grants WHERE receiver_fingerprint=?1 AND category=?2 AND grant_gen=?3",
                        params![fp, DataCategory::PublicResearch.as_str(), new_gen as i64],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
                if changed != 1 || present == 0 {
                    return Err("未能持久化公开研究接收方授权。".into());
                }
                granted_new_gen = Some((fp.to_owned(), new_gen));
            }
            ReceiverGrantOp::RequireExisting(fp) => {
                let revoked: i64 = tx
                    .query_row(
                        "SELECT COUNT(*) FROM research_revocations WHERE scope IN ('global', 'receiver_invalidation')",
                        [],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
                if revoked > 0 {
                    return Err("公开研究授权已撤销，请先重新授权入口与当前模型。".into());
                }
                if !Self::has_effective_public_research_grant_in(&tx, fp)? {
                    return Err(
                        "当前模型缺少独立的公开研究接收方授权，请先重新授权入口与模型。".into(),
                    );
                }
            }
            ReceiverGrantOp::RevokeAll => {
                tx.execute(
                    "DELETE FROM receiver_grants WHERE category=?1",
                    [DataCategory::PublicResearch.as_str()],
                )
                .map_err(db_error)?;
                let remaining: i64 = tx
                    .query_row(
                        "SELECT COUNT(*) FROM receiver_grants WHERE category=?1",
                        [DataCategory::PublicResearch.as_str()],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
                if remaining != 0 {
                    return Err("未能撤销公开研究接收方授权。".into());
                }
            }
        }
        if clear_global_revocation {
            let cur_epoch: u64 = tx
                .query_row(
                    "SELECT v FROM preferences WHERE k=?1",
                    [Self::RECEIVER_EPOCH_PREF],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(db_error)?
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0);
            Self::write_pref_in(&tx, Self::CONSENT_EPOCH_PREF, &cur_epoch.to_string())?;
            tx.execute(
                "DELETE FROM research_revocations WHERE scope IN ('global', 'receiver_invalidation')",
                [],
            )
            .map_err(db_error)?;
            let revoked_remaining: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM research_revocations WHERE scope IN ('global', 'receiver_invalidation')",
                    [],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if revoked_remaining != 0 {
                return Err("未能清除公开研究撤销标记。".into());
            }
        }
        match sidepanel_emergency_op {
            SidepanelEmergencyOp::Preserve => {}
            SidepanelEmergencyOp::Set => {
                let now = chrono::Utc::now().timestamp_millis();
                let changed = tx
                    .execute(
                        "INSERT OR REPLACE INTO research_revocations(scope, revoked_at) VALUES('sidepanel_emergency', ?)",
                        params![now],
                    )
                    .map_err(db_error)?;
                let present: i64 = tx
                    .query_row(
                        "SELECT COUNT(*) FROM research_revocations WHERE scope='sidepanel_emergency'",
                        [],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
                if changed != 1 || present == 0 {
                    return Err("未能持久化侧边栏紧急隔离标记。".into());
                }
            }
            SidepanelEmergencyOp::Clear => {
                tx.execute(
                    "DELETE FROM research_revocations WHERE scope='sidepanel_emergency'",
                    [],
                )
                .map_err(db_error)?;
                let remaining: i64 = tx
                    .query_row(
                        "SELECT COUNT(*) FROM research_revocations WHERE scope='sidepanel_emergency'",
                        [],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
                if remaining != 0 {
                    return Err("未能清除侧边栏紧急隔离标记。".into());
                }
            }
        }
        tx.commit().map_err(db_error)?;
        self.commit_materialized_unresolved_clears(&materialized);
        if let Some((fp, new_gen)) = granted_new_gen {
            self.in_memory_grant_seq
                .set(self.in_memory_grant_seq.get().max(new_gen));
            self.revocation_quarantine
                .borrow_mut()
                .remove(&(fp, DataCategory::PublicResearch));
        }
        Ok(())
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn has_public_research_grant_for_fingerprint(
        &self,
        fingerprint: &str,
    ) -> Result<bool> {
        let grant_gen: Option<i64> = self
            .db
            .query_row(
                "SELECT grant_gen FROM receiver_grants WHERE receiver_fingerprint=? AND category=?",
                params![fingerprint, DataCategory::PublicResearch.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        let Some(g) = grant_gen else {
            return Ok(false);
        };
        let grant_gen = g.max(0) as u64;
        if self
            .revocation_quarantine
            .borrow()
            .contains(&(fingerprint.to_owned(), DataCategory::PublicResearch))
        {
            return Ok(false);
        }
        if self
            .scoped_revocation_quarantines
            .borrow()
            .iter()
            .any(|q| q.covers(fingerprint, grant_gen))
        {
            return Ok(false);
        }
        Ok(!Self::is_grant_covered_by_durable_revocations_in(
            &self.db,
            fingerprint,
            grant_gen,
        )?)
    }
}

#[cfg(feature = "native-runtime")]
pub(super) fn write_job_taints(db: &Connection, job: u64, taints: &TaintSet) -> Result<()> {
    let mask = taints.to_mask();
    let changed = db
        .execute(
            "INSERT INTO job_taints(job, mask) VALUES(?, ?)",
            params![job as i64, mask],
        )
        .map_err(db_error)?;
    if changed != 1 {
        return Err("未能持久化任务来源分类。".into());
    }
    let persisted: Option<i64> = db
        .query_row(
            "SELECT mask FROM job_taints WHERE job=?",
            [job as i64],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_error)?;
    if persisted != Some(mask) {
        return Err("任务来源分类持久化校验失败。".into());
    }
    Ok(())
}

pub(super) fn insert_line_taint(db: &Connection, line: i64, taints: &TaintSet) -> Result<()> {
    let expected = taints.to_mask();
    let changed = db
        .execute(
            "INSERT INTO line_taints(line, mask) VALUES(?, ?)",
            params![line, expected],
        )
        .map_err(db_error)?;
    if changed != 1 {
        return Err("未能持久化消息来源分类。".into());
    }
    let persisted: Option<i64> = db
        .query_row("SELECT mask FROM line_taints WHERE line=?", [line], |r| {
            r.get(0)
        })
        .optional()
        .map_err(db_error)?;
    if persisted != Some(expected) {
        return Err("消息来源分类持久化校验失败。".into());
    }
    Ok(())
}

pub(super) fn write_line_taint(db: &Connection, line: i64, taints: &TaintSet) -> Result<()> {
    let expected = taints.to_mask();
    let changed = db
        .execute(
            "INSERT INTO line_taints(line, mask) VALUES(?, ?)
             ON CONFLICT(line) DO UPDATE SET mask = mask | excluded.mask",
            params![line, expected],
        )
        .map_err(db_error)?;
    if changed != 1 {
        return Err("未能持久化消息来源分类。".into());
    }
    let persisted: Option<i64> = db
        .query_row("SELECT mask FROM line_taints WHERE line=?", [line], |r| {
            r.get(0)
        })
        .optional()
        .map_err(db_error)?;
    if persisted.is_none_or(|mask| (mask & expected) != expected) {
        return Err("消息来源分类持久化校验失败。".into());
    }
    Ok(())
}

pub(super) fn read_line_taint(db: &Connection, line: i64) -> Result<TaintSet> {
    let mask: Option<i64> = db
        .query_row("SELECT mask FROM line_taints WHERE line=?", [line], |r| {
            r.get(0)
        })
        .optional()
        .map_err(db_error)?;
    Ok(TaintSet::from_db(mask))
}

#[cfg_attr(not(feature = "native-runtime"), allow(dead_code))]
pub(super) fn merge_line_taint(db: &Connection, line: i64, extra: &TaintSet) -> Result<TaintSet> {
    let mut current = read_line_taint(db, line)?;
    current.union_with(extra);
    write_line_taint(db, line, &current)?;
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receiver_category_batch_rolls_back_on_partial_write_and_keeps_quarantine() {
        use crate::{inference::Provider, store::Store};
        use DataCategory::{LoggedInChromeRead, TabMetadataDisclosure};
        let db = Store::memory();
        let receiver = Receiver::new(Provider::Local, "http://127.0.0.1:8000/v1", "a");
        let requested = [TabMetadataDisclosure, LoggedInChromeRead];
        db.db
            .execute_batch(
                "CREATE TRIGGER ignore_second BEFORE INSERT ON receiver_grants
               WHEN NEW.category='logged_in_chrome_read'
               BEGIN SELECT RAISE(IGNORE); END;",
            )
            .unwrap();
        let before = db.current_grant_seq_resolved().0;
        assert!(db.grant_receiver_categories(&receiver, &requested).is_err());
        assert!(db.receiver_grants(&receiver).unwrap().categories.is_empty());
        assert_eq!(Store::current_grant_seq_in(&db.db).unwrap(), before);
        assert_eq!(db.in_memory_grant_seq_for_test(), before);

        // A failed regrant must not lift an in-memory block on an older row.
        db.grant_receiver_category(&receiver, TabMetadataDisclosure)
            .unwrap();
        db.db
            .execute_batch(
                "CREATE TRIGGER block_delete BEFORE DELETE ON receiver_grants
               BEGIN SELECT RAISE(IGNORE); END;",
            )
            .unwrap();
        assert!(
            db.revoke_receiver_category(&receiver, TabMetadataDisclosure)
                .is_err()
        );
        db.db.execute_batch("DROP TRIGGER block_delete;").unwrap();
        let quarantined = db.current_grant_seq_resolved().0;
        assert!(db.grant_receiver_categories(&receiver, &requested).is_err());
        assert!(db.receiver_grants(&receiver).unwrap().categories.is_empty());
        assert_eq!(Store::current_grant_seq_in(&db.db).unwrap(), quarantined);
        assert_eq!(db.in_memory_grant_seq_for_test(), quarantined);
        db.db.execute_batch("DROP TRIGGER ignore_second;").unwrap();
        db.grant_receiver_categories(&receiver, &requested).unwrap();
        assert_eq!(
            db.receiver_grants(&receiver).unwrap().categories,
            BTreeSet::from(requested)
        );
        assert_eq!(db.in_memory_grant_seq_for_test(), quarantined + 2);
    }

    #[test]
    fn receiver_category_batch_only_adds_distinct_missing_categories_for_the_named_receiver() {
        use crate::{inference::Provider, store::Store};
        use DataCategory::{LoggedInChromeRead, TabMetadataDisclosure};
        let db = Store::memory();
        let a = Receiver::new(Provider::Local, "http://127.0.0.1:8000/v1", "a");
        let b = Receiver::new(Provider::Local, "http://127.0.0.1:8000/v1", "b");
        db.grant_receiver_category(&a, TabMetadataDisclosure)
            .unwrap();
        let before = db.current_grant_seq_resolved().0;
        let requested = [
            TabMetadataDisclosure,
            LoggedInChromeRead,
            LoggedInChromeRead,
        ];
        db.grant_receiver_categories(&a, &requested).unwrap();
        db.grant_receiver_categories(&a, &requested).unwrap();
        db.grant_receiver_categories(&b, &[]).unwrap();
        assert_eq!(
            db.receiver_grants(&a).unwrap().categories,
            BTreeSet::from(requested)
        );
        assert!(db.receiver_grants(&b).unwrap().categories.is_empty());
        assert_eq!(Store::current_grant_seq_in(&db.db).unwrap(), before + 1);
        assert_eq!(db.in_memory_grant_seq_for_test(), before + 1);
        db.grant_receiver_category(&a, TabMetadataDisclosure)
            .unwrap();
        assert_eq!(db.in_memory_grant_seq_for_test(), before + 2);
    }

    #[test]
    fn missing_taint_row_defaults_to_unknown_legacy_not_public() {
        let legacy = TaintSet::from_db(None);
        assert!(!legacy.is_public());
        assert!(legacy.contains(TaintClass::UnknownLegacy));
        assert!(TaintSet::from_db(Some(0)).is_public());
        assert!(TaintSet::from_db(Some(-1)).contains(TaintClass::UnknownLegacy));
        assert!(TaintSet::from_db(Some(1 << 9)).contains(TaintClass::UnknownLegacy));
    }

    #[test]
    fn union_preserves_independent_private_local_and_logged_in_chrome_classes() {
        let local = TaintSet::singleton(TaintClass::PrivateLocal);
        let chrome = TaintSet::singleton(TaintClass::LoggedInChrome);
        let mixed = local.union(&chrome);
        assert!(mixed.contains(TaintClass::PrivateLocal));
        assert!(mixed.contains(TaintClass::LoggedInChrome));
        assert!(!mixed.contains(TaintClass::UnknownLegacy));
        assert_eq!(TaintSet::from_db(Some(mixed.to_mask())), mixed);

        #[cfg(feature = "native-runtime")]
        {
            let receiver = Receiver::new(
                crate::inference::Provider::Local,
                "http://127.0.0.1:3425/v1/",
                "group/never-stuck",
            );
            let other_model = Receiver::new(
                crate::inference::Provider::Local,
                "http://127.0.0.1:3425/v1",
                "other-model",
            );
            assert_ne!(receiver.fingerprint(), other_model.fingerprint());

            let only_local =
                ReceiverGrants::for_receiver(&receiver, [DataCategory::LocalFilesDisclosure]);
            assert!(only_local.permits_taints(&receiver, &local).is_ok());
            assert_eq!(
                only_local.permits_taints(&receiver, &mixed),
                Err(TaintClass::LoggedInChrome)
            );

            let only_chrome =
                ReceiverGrants::for_receiver(&receiver, [DataCategory::LoggedInChromeRead]);
            assert!(only_chrome.permits_taints(&receiver, &chrome).is_ok());
            assert_eq!(
                only_chrome.permits_taints(&receiver, &mixed),
                Err(TaintClass::PrivateLocal)
            );

            let both = ReceiverGrants::for_receiver(
                &receiver,
                [
                    DataCategory::LocalFilesDisclosure,
                    DataCategory::LoggedInChromeRead,
                ],
            );
            assert!(both.permits_taints(&receiver, &mixed).is_ok());
            // Changing model automatically invalidates grants, even for Local endpoints.
            assert!(both.permits_taints(&other_model, &mixed).is_err());
            assert!(!both.permits_category(&other_model, DataCategory::LocalFilesDisclosure));
        }
    }
}
