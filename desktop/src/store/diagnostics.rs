//! Minimal tool journal. No arguments, model output, navigated URLs, profile
//! names, raw errors, or model-issued call IDs enter these tables.
use super::{Connection, OptionalExtension, Result, Store, Value, db_error, json, params};
use chrono::{DateTime, SecondsFormat, Utc};
use ring::{
    digest::{SHA256, digest},
    hmac,
};
use std::collections::BTreeMap;

const DAYS: i64 = 30;
const INVALID: &str = "诊断查询范围无效";
const UNAVAILABLE: &str = "读取本机操作记录失败，请检查存储后重试。";
const TOO_LARGE: &str = "所选记录过多，请缩小时间范围后再导出。";
pub(crate) const OUTCOME_UNKNOWN_STOP: &str =
    "操作已发出但未取得可信终态回执，已停止后续动作。请人工检查页面结果，勿自动重试。";

/// Originating browser `(tab_id, origin_peer, navigation_key)` tuple for an uncertain operation (`R48-P1-10`).
pub(crate) type OperationTarget = (i64, Option<String>, Option<String>);

/// Only actions on the page. A browser receipt confirms the interaction,
/// never a completed payment, submission or other outcome on the site.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct TaskWindowProgress {
    pub actions: BTreeMap<String, ActionCounts>,
    pub incomplete: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ActionCounts {
    pub acknowledged: usize,
    pub uncertain: usize,
    pub not_sent: usize,
}

impl TaskWindowProgress {
    pub fn needs_review(&self) -> bool {
        self.incomplete
            || self
                .actions
                .values()
                .any(|a| a.acknowledged > 0 || a.uncertain > 0)
    }
}

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("
        CREATE TABLE IF NOT EXISTS native_operations(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            line INTEGER NOT NULL REFERENCES host_messages(line) ON DELETE CASCADE,
            started INTEGER NOT NULL,
            call TEXT NOT NULL UNIQUE DEFAULT(lower(hex(randomblob(16)))),
            tool TEXT NOT NULL,
            duration INTEGER NOT NULL DEFAULT 0,
            outcome TEXT CHECK(outcome IN ('ok','failed','denied','cancelled'))
        );
        CREATE TABLE IF NOT EXISTS operation_tickets(
            operation_id INTEGER PRIMARY KEY REFERENCES native_operations(id) ON DELETE CASCADE,
            ticket INTEGER NOT NULL,
            line INTEGER NOT NULL REFERENCES lines(id) ON DELETE CASCADE
        );
        CREATE UNIQUE INDEX IF NOT EXISTS pending_operation ON native_operations(line) WHERE outcome IS NULL;
        CREATE INDEX IF NOT EXISTS window_action_line ON native_operations(line)
            WHERE tool IN ('click','select_option','type');
        CREATE INDEX IF NOT EXISTS operation_time ON native_operations(started);
        CREATE TABLE IF NOT EXISTS operation_dispatched(
            operation_id INTEGER PRIMARY KEY REFERENCES native_operations(id) ON DELETE CASCADE,
            line INTEGER NOT NULL REFERENCES lines(id) ON DELETE CASCADE,
            tool TEXT NOT NULL,
            side_effect INTEGER NOT NULL DEFAULT 1,
            dispatched_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS dispatched_line ON operation_dispatched(line);
        CREATE TABLE IF NOT EXISTS operation_uncertain(
            operation_id INTEGER PRIMARY KEY REFERENCES native_operations(id) ON DELETE CASCADE,
            line INTEGER NOT NULL REFERENCES lines(id) ON DELETE CASCADE,
            tool TEXT NOT NULL,
            created INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS uncertain_line ON operation_uncertain(line);
        CREATE TABLE IF NOT EXISTS uncertain_lines(
            line INTEGER PRIMARY KEY REFERENCES lines(id) ON DELETE CASCADE,
            created INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS operation_targets(
            operation_id INTEGER PRIMARY KEY REFERENCES native_operations(id) ON DELETE CASCADE,
            line INTEGER NOT NULL REFERENCES lines(id) ON DELETE CASCADE,
            tab_id INTEGER NOT NULL,
            origin_peer TEXT,
            navigation_key TEXT
        );
        CREATE INDEX IF NOT EXISTS operation_targets_line ON operation_targets(line);
        CREATE TABLE IF NOT EXISTS outbound_dispatched(
            call_id TEXT PRIMARY KEY,
            lease_thread TEXT NOT NULL,
            tool TEXT NOT NULL,
            side_effect INTEGER NOT NULL DEFAULT 1,
            dispatched_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS native_diagnostics(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            line INTEGER REFERENCES lines(id) ON DELETE CASCADE,
            created INTEGER NOT NULL,
            entry_surface TEXT NOT NULL,
            delivery_mode TEXT NOT NULL,
            routing_reason TEXT NOT NULL,
            stage TEXT NOT NULL,
            toolset_version TEXT NOT NULL,
            provider TEXT NOT NULL,
            round INTEGER NOT NULL DEFAULT 0,
            error_code TEXT NOT NULL,
            tool_category TEXT NOT NULL,
            tool_digest TEXT
        );
        CREATE INDEX IF NOT EXISTS diagnostic_time ON native_diagnostics(created);
        DROP TRIGGER IF EXISTS stop_operation;
        CREATE TRIGGER stop_operation AFTER UPDATE OF state ON lines
          WHEN old.state='live' AND new.state<>'live' BEGIN
            INSERT OR IGNORE INTO operation_uncertain(operation_id, line, tool, created)
              SELECT o.id, o.line, o.tool, cast(unixepoch('subsec')*1000 AS INTEGER)
              FROM native_operations o
              JOIN operation_dispatched d ON d.operation_id = o.id
              WHERE o.line = new.id AND o.outcome IS NULL AND d.side_effect = 1;
            INSERT OR IGNORE INTO uncertain_lines(line, created)
              SELECT o.line, cast(unixepoch('subsec')*1000 AS INTEGER)
              FROM native_operations o
              JOIN operation_dispatched d ON d.operation_id = o.id
              WHERE o.line = new.id AND o.outcome IS NULL AND d.side_effect = 1;
            UPDATE native_operations SET outcome='failed',
              duration=max(0,cast(unixepoch('subsec')*1000 AS INTEGER)-started)
              WHERE line=new.id AND outcome IS NULL
                AND id IN (
                  SELECT operation_id FROM operation_uncertain WHERE line=new.id
                  UNION
                  SELECT operation_id FROM operation_dispatched WHERE line=new.id AND side_effect=1
                );
            UPDATE native_operations SET outcome='cancelled',
              duration=max(0,cast(unixepoch('subsec')*1000 AS INTEGER)-started)
              WHERE line=new.id AND outcome IS NULL
                AND id NOT IN (SELECT operation_id FROM operation_dispatched WHERE line=new.id AND side_effect=1);
          END;").map_err(db_error)?;
    // Startup crash recovery: promote ANY unresolved dispatched side-effect
    // operation (whether `outcome IS NULL`, `'cancelled'`, or `'failed'` —
    // anything other than verified `'ok'`) to `operation_uncertain` +
    // `uncertain_lines` BEFORE transitioning crashed `'live'` lines in this
    // same `setup` transaction (P0-07). Fail closed if verification fails.
    db.execute(
        "INSERT OR IGNORE INTO operation_uncertain(operation_id, line, tool, created)
         SELECT o.id, o.line, o.tool, cast(unixepoch('subsec')*1000 AS INTEGER)
         FROM native_operations o
         JOIN operation_dispatched d ON d.operation_id = o.id
         JOIN lines l ON l.id = o.line
         WHERE d.side_effect = 1
           AND (o.outcome IS NULL OR o.outcome <> 'ok')",
        [],
    )
    .map_err(db_error)?;
    db.execute(
        "INSERT OR IGNORE INTO uncertain_lines(line, created)
         SELECT DISTINCT line, created FROM operation_uncertain",
        [],
    )
    .map_err(db_error)?;
    db.execute(
        "INSERT OR IGNORE INTO uncertain_lines(line, created)
         SELECT DISTINCT o.line, cast(unixepoch('subsec')*1000 AS INTEGER)
         FROM native_operations o
         JOIN operation_dispatched d ON d.operation_id = o.id
         WHERE d.side_effect = 1
           AND (o.outcome IS NULL OR o.outcome <> 'ok')",
        [],
    )
    .map_err(db_error)?;
    let missing_recovery: bool = db
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM native_operations o
                JOIN operation_dispatched d ON d.operation_id = o.id
                WHERE d.side_effect = 1
                  AND (o.outcome IS NULL OR o.outcome <> 'ok')
                  AND (
                    NOT EXISTS(SELECT 1 FROM operation_uncertain u WHERE u.operation_id = o.id)
                    OR NOT EXISTS(SELECT 1 FROM uncertain_lines ul WHERE ul.line = o.line)
                  )
             )",
            [],
            |r| r.get(0),
        )
        .map_err(db_error)?;
    if missing_recovery {
        return Err("启动恢复未能持久化未确认操作的防重放标记。".into());
    }
    db.execute(
        "UPDATE native_operations SET outcome='failed',
           duration=max(0,cast(unixepoch('subsec')*1000 AS INTEGER)-started)
         WHERE id IN (
             SELECT operation_id FROM operation_uncertain
             UNION
             SELECT operation_id FROM operation_dispatched WHERE side_effect = 1
           )
           AND (outcome IS NULL OR outcome = 'cancelled')",
        [],
    )
    .map_err(db_error)?;
    db.execute(
        "UPDATE lines SET state=?1
         WHERE state IN ('live','上次生成意外中断','已停止生成')
           AND id IN (
             SELECT line FROM operation_uncertain
             UNION
             SELECT line FROM uncertain_lines
             UNION
             SELECT d.line FROM operation_dispatched d
             JOIN native_operations o ON o.id = d.operation_id
             WHERE d.side_effect = 1 AND (o.outcome IS NULL OR o.outcome <> 'ok')
           )",
        [OUTCOME_UNKNOWN_STOP],
    )
    .map_err(db_error)?;
    db.execute(
        "UPDATE lines SET state='上次生成意外中断' WHERE state='live'",
        [],
    )
    .map_err(db_error)?;
    // Migrate existing `operation_targets` tables created before `origin_peer` / `navigation_key` existed (`R46-P1-09`, `R48-P1-10`).
    for col in ["origin_peer", "navigation_key"] {
        let has_col: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('operation_targets') WHERE name=?1)",
                [col],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if !has_col {
            let _ = db.execute(
                &format!("ALTER TABLE operation_targets ADD COLUMN {col} TEXT"),
                [],
            );
        }
    }
    sweep(db)
}
fn sweep(db: &Connection) -> Result<()> {
    let limit = cutoff();
    // Never delete uncertain or unresolved/failed dispatched side-effect operation rows
    // during 30-day diagnostic retention sweep (P0-07), while allowing verified completed
    // (`ok` / `denied`) operations to expire per the 30-day retention policy (`R23-P2-07`).
    db.execute(
        "DELETE FROM native_operations
         WHERE started<? AND outcome IS NOT NULL
           AND id NOT IN (
             SELECT operation_id FROM operation_uncertain
             UNION
             SELECT d.operation_id FROM operation_dispatched d
             JOIN native_operations o ON o.id = d.operation_id
             WHERE d.side_effect = 1 AND (o.outcome IS NULL OR o.outcome NOT IN ('ok', 'denied'))
           )",
        [limit],
    )
    .map_err(db_error)?;
    db.execute(
        "DELETE FROM operation_dispatched WHERE operation_id NOT IN (SELECT id FROM native_operations)",
        [],
    )
    .map_err(db_error)?;
    db.execute("DELETE FROM native_diagnostics WHERE created<?", [limit])
        .map_err(db_error)?;
    Ok(())
}
fn cutoff() -> i64 {
    Utc::now().timestamp_millis() - DAYS * 86_400_000
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Ok,
    Denied,
    Failed,
    NotDispatched,
    /// Post-dispatch failure positively verified as cleanly rejected (zero unknown
    /// side effect; clears `operation_dispatched` while recording `"failed"`, `R3-P1-01`).
    ConfirmedRejected,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntrySurface {
    Main,
    Mini,
    Sidepanel,
    Outbound,
}

impl EntrySurface {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Mini => "mini",
            Self::Sidepanel => "sidepanel",
            Self::Outbound => "outbound",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeliveryMode {
    #[allow(dead_code)]
    Automatic,
    PublicResearch,
    IsolatedCdp,
    Chrome,
    Text,
    #[allow(dead_code)]
    App,
    PanelTools,
}

impl DeliveryMode {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::PublicResearch => "public_research",
            Self::IsolatedCdp => "isolated_cdp",
            Self::Chrome => "chrome",
            Self::Text => "text",
            Self::App => "app",
            Self::PanelTools => "panel_tools",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RoutingReason {
    PublicResearchEligible,
    IsolatedCdpEligible,
    ChromeEscalationRequired,
    PublicResearchDisabled,
    PublicResearchReceiverMismatch,
    PublicResearchNonPublicContext,
    PublicResearchOfflineVeto,
    PublicResearchCapacityReached,
    PublicResearchAdmissionFailed,
    ChromeSuggested,
    ChromeExplicitOrBound,
    PanelToolsEnabled,
    PanelTextFallback,
    TextOnlySelected,
    #[allow(dead_code)]
    AppSelected,
}

impl RoutingReason {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::PublicResearchEligible => "public_research_eligible",
            Self::IsolatedCdpEligible => "isolated_cdp_eligible",
            Self::ChromeEscalationRequired => "chrome_escalation_required",
            Self::PublicResearchDisabled => "public_research_disabled",
            Self::PublicResearchReceiverMismatch => "public_research_receiver_mismatch",
            Self::PublicResearchNonPublicContext => "public_research_non_public_context",
            Self::PublicResearchOfflineVeto => "public_research_offline_veto",
            Self::PublicResearchCapacityReached => "public_research_capacity_reached",
            Self::PublicResearchAdmissionFailed => "public_research_admission_failed",
            Self::ChromeSuggested => "chrome_suggested",
            Self::ChromeExplicitOrBound => "chrome_explicit_or_bound",
            Self::PanelToolsEnabled => "panel_tools_enabled",
            Self::PanelTextFallback => "panel_text_fallback",
            Self::TextOnlySelected => "text_only_selected",
            Self::AppSelected => "app_selected",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiagnosticStage {
    Route,
    #[allow(dead_code)]
    Proposal,
    Validation,
    #[allow(dead_code)]
    Dispatch,
    Execution,
    Recovery,
    Terminal,
}

impl DiagnosticStage {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Route => "route",
            Self::Proposal => "proposal",
            Self::Validation => "validation",
            Self::Dispatch => "dispatch",
            Self::Execution => "execution",
            Self::Recovery => "recovery",
            Self::Terminal => "terminal",
        }
    }
}

/// Strictly sanitized diagnostic event. Raw user text, URLs, arguments, and
/// arbitrary model tool names are NEVER stored; unknown names are hashed with
/// a session-scoped HMAC key.
#[derive(Clone, Debug)]
pub(crate) struct DiagnosticEvent {
    pub entry_surface: EntrySurface,
    pub delivery_mode: DeliveryMode,
    pub routing_reason: RoutingReason,
    pub stage: DiagnosticStage,
    pub toolset_version: &'static str,
    pub provider: &'static str,
    pub round: u32,
    pub error_code: &'static str,
    pub tool_category: &'static str,
    pub tool_name_for_digest: Option<String>,
}

fn sanitize_slug(raw: &str) -> &str {
    if !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
    {
        raw
    } else {
        "other"
    }
}

fn tool_digest(key: &hmac::Key, name: &str) -> String {
    let tag = hmac::sign(key, name.as_bytes());
    hex::encode(&tag.as_ref()[..8])
}

fn iso(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_default()
}

fn evidence() -> Value {
    json!({"source":"native_operations","params_included":false,"result_summary_included":false,
        "error_text_included":false,"error_fingerprint_only":true,"retention_days":DAYS})
}
fn bound(m: &Value, name: &str, default: i64) -> Result<i64> {
    match m.get(name) {
        None => Ok(default),
        Some(v) => DateTime::parse_from_rfc3339(v.as_str().ok_or(INVALID)?)
            .map(|t| t.timestamp_millis())
            .map_err(|_| INVALID.into()),
    }
}
fn filter<'a>(m: &'a Value, name: &str) -> Result<&'a str> {
    match m.get(name) {
        None => Ok(""),
        Some(v) => v
            .as_str()
            .filter(|s| s.len() <= 256 && !s.contains(char::is_control))
            .ok_or_else(|| INVALID.into()),
    }
}
fn count(m: &Value, name: &str, default: u64) -> Result<u64> {
    m.get(name).map_or(Ok(default), |v| {
        v.as_u64()
            .filter(|n| *n <= 1_000_000)
            .ok_or_else(|| INVALID.into())
    })
}

pub(crate) fn error(m: &Value, reason: &str) -> Value {
    let mut reply = match m["type"].as_str() {
        Some("history.query") => json!({"type":"history.result","operations":[]}),
        Some("history.export") => json!({"type":"history.exported","data":[]}),
        _ => json!({"type":"history.failure_events","events":[]}),
    };
    reply["error"] = json!(reason);
    if reason == UNAVAILABLE {
        reply["unreadable"] = json!(true);
    }
    reply
}

impl Store {
    /// Read one consistent snapshot for the selected interrupted reply. This
    /// also runs during render, so a busy database must not hang the editor.
    pub(crate) fn task_window_progress(&self, line: i64) -> Result<TaskWindowProgress> {
        self.with_nonblocking_busy_timeout_ref(|db| {
            let mut stmt = db.db.prepare_cached(
                "SELECT COUNT(o.id) FILTER (WHERE o.outcome='ok' AND u.operation_id IS NULL),
                        COUNT(o.id) FILTER (WHERE u.operation_id IS NOT NULL OR
                            (d.operation_id IS NOT NULL AND o.outcome IS NOT 'ok')),
                        COUNT(o.id) FILTER (WHERE o.outcome IN ('cancelled','failed','denied')
                            AND d.operation_id IS NULL AND u.operation_id IS NULL),
                        m.created < ?3 OR instr(l.state, ?4)>0 OR
                            EXISTS(SELECT 1 FROM uncertain_lines WHERE line=l.id), o.tool
                 FROM desktop_task_window_turns w
                 JOIN lines l ON l.id=w.line
                 JOIN host_messages m ON m.line=l.id AND m.thread=l.thread
                 LEFT JOIN native_operations o ON o.line=l.id AND o.tool IN ('click','select_option','type')
                 LEFT JOIN operation_dispatched d ON d.operation_id=o.id
                 LEFT JOIN operation_uncertain u ON u.operation_id=o.id
                 WHERE l.id=?1 AND l.thread=?2 AND l.user=0 AND l.state NOT IN ('','live')
                    AND l.id=(SELECT MAX(id) FROM lines WHERE thread=?2)
                 GROUP BY l.id,o.tool"
            ).map_err(db_error)?;
            let mut rows = stmt.query(params![line, db.selected, cutoff(), OUTCOME_UNKNOWN_STOP])
                .map_err(db_error)?;
            let mut result = None;
            while let Some(row) = rows.next().map_err(db_error)? {
                let progress = result.get_or_insert_with(TaskWindowProgress::default);
                progress.incomplete = row.get(3).map_err(db_error)?;
                if let Some(tool) = row.get::<_, Option<String>>(4).map_err(db_error)? {
                    progress.actions.insert(tool, ActionCounts {
                        acknowledged: row.get(0).map_err(db_error)?,
                        uncertain: row.get(1).map_err(db_error)?,
                        not_sent: row.get(2).map_err(db_error)?,
                    });
                }
            }
            result.ok_or_else(|| UNAVAILABLE.to_owned())
        })
    }

    // Caller passes a name from the native registry after the inference layer
    // matches it against the exact list advertised to this turn. Returns the
    // immutable AUTOINCREMENT `operation_id` so late receipts can never settle
    // a successor operation even if `lines.id` is reused after regeneration.
    pub(crate) fn start_operation(&self, ticket: u64, tool: &str) -> Result<i64> {
        let line = self
            .runs
            .iter()
            .find(|r| r.ticket == ticket)
            .ok_or("stale_ticket")?
            .row;
        if tool.is_empty()
            || tool.len() > 80
            || !tool.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(INVALID.into());
        }
        sweep(&self.db)?;
        let op_id: Option<i64> = self
            .db
            .query_row(
                "INSERT INTO native_operations(line,started,tool) VALUES(?,?,?) RETURNING id",
                params![line, Utc::now().timestamp_millis(), tool],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        let Some(op_id) = op_id else {
            return Err("未能记录工具操作，已阻止派发。".into());
        };
        let verified: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM native_operations WHERE id=?1 AND line=?2 AND tool=?3 AND outcome IS NULL)",
                params![op_id, line, tool],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if !verified {
            return Err("工具操作记录校验失败，已阻止派发。".into());
        }
        let owner_inserted = self
            .db
            .execute(
                "INSERT OR REPLACE INTO operation_tickets(operation_id, ticket, line) VALUES(?,?,?)",
                params![op_id, ticket as i64, line],
            )
            .map_err(db_error)?;
        if owner_inserted != 1 {
            return Err("工具操作归属记录校验失败，已阻止派发。".into());
        }
        Ok(op_id)
    }

    /// Non-blocking single-attempt `start_operation + mark_operation_dispatched_by_id`
    /// (`R7-P1-07`): uses `busy_timeout(ZERO)` and classifies `SQLITE_BUSY`/`SQLITE_LOCKED`
    /// explicitly so GPUI never stalls for 5,000 ms under SQLite write contention.
    pub(crate) fn try_start_operation_dispatched_nonblocking(
        &mut self,
        ticket: u64,
        tool: &str,
        side_effect: bool,
    ) -> std::result::Result<i64, super::NonblockingFinishError> {
        let line = self
            .runs
            .iter()
            .find(|r| r.ticket == ticket)
            .ok_or_else(|| super::NonblockingFinishError::Fatal("stale_ticket".into()))?
            .row;
        if tool.is_empty()
            || tool.len() > 80
            || !tool.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(super::NonblockingFinishError::Fatal(INVALID.into()));
        }
        self.with_nonblocking_busy_timeout(|db| {
            let map_sql = |e: rusqlite::Error| {
                if super::is_sqlite_busy_err(&e) {
                    super::NonblockingFinishError::Busy(db_error(e))
                } else {
                    super::NonblockingFinishError::Fatal(db_error(e))
                }
            };
            let tx = db
                .db
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(map_sql)?;
            let now = Utc::now().timestamp_millis();
            let op_id: Option<i64> = tx
                .query_row(
                    "INSERT INTO native_operations(line,started,tool) VALUES(?,?,?) RETURNING id",
                    params![line, now, tool],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql)?;
            let Some(op_id) = op_id else {
                return Err(super::NonblockingFinishError::Fatal(
                    "未能记录工具操作，已阻止派发。".into(),
                ));
            };
            let ticket_rows = tx
                .execute(
                    "INSERT OR REPLACE INTO operation_tickets(operation_id, ticket, line) VALUES(?,?,?)",
                    params![op_id, ticket as i64, line],
                )
                .map_err(map_sql)?;
            if ticket_rows != 1 {
                return Err(super::NonblockingFinishError::Fatal(
                    "工具操作归属记录校验失败，已阻止派发。".into(),
                ));
            }
            let disp_rows = tx
                .execute(
                    "INSERT OR REPLACE INTO operation_dispatched(operation_id, line, tool, side_effect, dispatched_at)
                     VALUES(?,?,?,?,?)",
                    params![op_id, line, tool, i64::from(side_effect), now],
                )
                .map_err(map_sql)?;
            if disp_rows != 1 {
                return Err(super::NonblockingFinishError::Fatal(
                    "持久化操作派发记录失败，已阻止派发。".into(),
                ));
            }
            // Verify the complete `(operation, ticket, line, tool, dispatch_marker)`
            // relationship inside the SAME transaction before committing (`R8-P0-04`)
            // so silently ignored SQLite writes NEVER acknowledge a reservation.
            let persisted: bool = tx
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1
                        FROM native_operations o
                        JOIN operation_tickets t ON t.operation_id = o.id
                        JOIN operation_dispatched d ON d.operation_id = o.id
                        WHERE o.id = ?1
                          AND o.line = ?2
                          AND o.tool = ?3
                          AND o.outcome IS NULL
                          AND t.ticket = ?4
                          AND t.line = ?2
                          AND d.line = ?2
                          AND d.tool = ?3
                          AND d.side_effect = ?5
                    )",
                    params![op_id, line, tool, ticket as i64, i64::from(side_effect)],
                    |r| r.get(0),
                )
                .map_err(map_sql)?;
            if !persisted {
                return Err(super::NonblockingFinishError::Fatal(
                    "持久化操作派发与归属记录校验失败，已阻止派发。".into(),
                ));
            }
            tx.commit().map_err(map_sql)?;
            if side_effect {
                db.note_dispatched_side_effect_in_memory(line, op_id);
            }
            Ok(op_id)
        })
    }

    /// Durably mark an operation dispatched using its immutable `operation_id`
    /// (used for approved local-library and Fleet mutations before executing — R6-P0-08).
    pub(crate) fn mark_operation_dispatched_by_id(
        &self,
        op_id: i64,
        tool: &str,
        side_effect: bool,
    ) -> Result<()> {
        if op_id <= 0 {
            return Err("缺少有效的工具操作记录，已阻止派发。".into());
        }
        let line: Option<i64> = self
            .db
            .query_row(
                "SELECT line FROM native_operations WHERE id=?1 AND tool=?2 AND outcome IS NULL",
                params![op_id, tool],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        let Some(line) = line else {
            return Err("工具操作记录已失效，已阻止派发。".into());
        };
        let now = Utc::now().timestamp_millis();
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        tx.execute(
            "INSERT OR REPLACE INTO operation_dispatched(operation_id, line, tool, side_effect, dispatched_at)
             VALUES(?, ?, ?, ?, ?)",
            params![op_id, line, tool, i32::from(side_effect), now],
        )
        .map_err(db_error)?;
        let persisted: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM operation_dispatched WHERE operation_id=?1 AND line=?2 AND side_effect=?3)",
                params![op_id, line, i32::from(side_effect)],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if !persisted {
            return Err("持久化操作派发记录失败，已阻止继续派发。".into());
        }
        tx.commit().map_err(db_error)?;
        if side_effect {
            self.note_dispatched_side_effect_in_memory(line, op_id);
        }
        Ok(())
    }

    /// Apply a verified non-unknown executor outcome inside an existing SQLite
    /// transaction (`R23-P2-06`, `R24-P2-04`).
    pub(crate) fn settle_verified_in(
        conn: &Connection,
        op_id: i64,
        tool: &str,
        outcome: Outcome,
    ) -> Result<()> {
        if outcome == Outcome::Unknown {
            return Ok(());
        }
        let now = Utc::now().timestamp_millis();
        let already_uncertain: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM operation_uncertain WHERE operation_id=?)",
                [op_id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        // Never allow a late deferred `Ok` / `Failed` settlement to overwrite an
        // operation already durably marked uncertain; ONLY `NotDispatched` may clear it
        // (`R8-P0-05`).
        if already_uncertain && outcome != Outcome::NotDispatched {
            conn.execute(
                "UPDATE native_operations SET outcome='failed',duration=max(0,?-started)
                 WHERE id=? AND tool=? AND (outcome IS NULL OR outcome='cancelled')",
                params![now, op_id, tool],
            )
            .map_err(db_error)?;
            return Ok(());
        }
        let tag = match outcome {
            Outcome::Ok => "ok",
            Outcome::Failed | Outcome::NotDispatched | Outcome::ConfirmedRejected => "failed",
            Outcome::Denied => "denied",
            Outcome::Unknown => unreachable!(),
        };
        let n = conn
            .execute(
                "UPDATE native_operations SET outcome=?,duration=max(0,?-started)
                 WHERE id=? AND tool=? AND outcome IS NULL",
                params![tag, now, op_id, tool],
            )
            .map_err(db_error)?;
        if n == 0 {
            // Verify why zero rows changed (`R27-P2-04`): accept genuinely deleted/retired
            // rows or already-settled operations, but reject an ignored update that left
            // a live operation unsettled (`outcome IS NULL`) so deferred fallback stays active.
            let stored: Option<Option<String>> = conn
                .query_row(
                    "SELECT outcome FROM native_operations WHERE id=? AND tool=?",
                    params![op_id, tool],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db_error)?;
            if matches!(stored, Some(None)) {
                return Err(UNAVAILABLE.into());
            }
        }
        if matches!(
            outcome,
            Outcome::NotDispatched | Outcome::Denied | Outcome::ConfirmedRejected
        ) {
            if outcome == Outcome::NotDispatched {
                let line: Option<i64> = conn
                    .query_row(
                        "SELECT line FROM native_operations WHERE id=?",
                        [op_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(db_error)?;
                if let Some(line) = line {
                    Self::reconcile_not_dispatched_in(conn, op_id, line)?;
                } else {
                    conn.execute(
                        "DELETE FROM operation_dispatched WHERE operation_id=?",
                        [op_id],
                    )
                    .map_err(db_error)?;
                }
            } else {
                conn.execute(
                    "DELETE FROM operation_dispatched WHERE operation_id=?",
                    [op_id],
                )
                .map_err(db_error)?;
            }
            // Verify dispatch record disappearance (matching `finish_operation_by_id`)
            // so a silently ignored DELETE rolls back instead of committing a partial
            // settlement that later falsely promotes `OutcomeUnknown` (`R28-P2-02`).
            let remaining: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM operation_dispatched WHERE operation_id=?",
                    [op_id],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if remaining != 0 {
                return Err(UNAVAILABLE.into());
            }
        }
        Ok(())
    }

    /// Reconcile a trusted `Outcome::NotDispatched` proof against any prior Stop-claimed
    /// `operation_uncertain` / `uncertain_lines` / `OUTCOME_UNKNOWN_STOP` markers (`R6-P1-06`).
    /// Clears ONLY this `op_id`'s uncertainty; if ANY independent uncertain or unresolved
    /// side-effecting op remains on the same `line`, line-level uncertainty is preserved!
    pub(crate) fn reconcile_not_dispatched_in(
        conn: &Connection,
        op_id: i64,
        line: i64,
    ) -> Result<()> {
        conn.execute(
            "DELETE FROM operation_dispatched WHERE operation_id=?",
            [op_id],
        )
        .map_err(db_error)?;
        conn.execute(
            "DELETE FROM operation_uncertain WHERE operation_id=?",
            [op_id],
        )
        .map_err(db_error)?;
        let other_uncertain: bool = conn
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM operation_uncertain WHERE line=?1
                    UNION ALL
                    SELECT 1 FROM operation_dispatched d
                    JOIN native_operations o ON o.id = d.operation_id
                    WHERE d.line=?1 AND d.side_effect=1
                      AND (o.outcome IS NULL OR o.outcome <> 'ok')
                )",
                [line],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if !other_uncertain {
            conn.execute("DELETE FROM uncertain_lines WHERE line=?", [line])
                .map_err(db_error)?;
            conn.execute(
                "UPDATE lines SET state='已停止生成' WHERE id=?1 AND state=?2",
                params![line, OUTCOME_UNKNOWN_STOP],
            )
            .map_err(db_error)?;
        }
        Ok(())
    }

    /// Synchronously settle a verified terminal browser receipt on the main event loop
    /// BEFORE a subsequent `chat.abort` can misclassify the already-completed operation
    /// as `OutcomeUnknown` while waiting for the worker's `Event::ToolReceipt` (`R22-P2-06`).
    pub(crate) fn settle_verified_operation_by_id(
        &self,
        op_id: i64,
        tool: &str,
        outcome: Outcome,
    ) -> Result<()> {
        if outcome == Outcome::Unknown {
            return Ok(());
        }
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        Self::settle_verified_in(&tx, op_id, tool, outcome)?;
        tx.commit().map_err(db_error)?;
        // Clear the in-memory dispatched side-effect mirror on every authoritative
        // safe settlement (`R12-P1-01`) so a subsequent contended Stop never reports
        // false `OutcomeUnknown` for an already-verified Chrome receipt!
        self.clear_dispatched_side_effect_in_memory(op_id);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn finish_operation(&self, ticket: u64, tool: &str, outcome: Outcome) -> Result<()> {
        let Some(line) = self.line_for_ticket(ticket) else {
            return Ok(());
        };
        let latest: Option<i64> = self
            .db
            .query_row(
                "SELECT id FROM native_operations WHERE line=? AND tool=? ORDER BY id DESC LIMIT 1",
                params![line, tool],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        let Some(op_id) = latest else {
            return if self.runs.iter().any(|r| r.ticket == ticket) {
                Err(UNAVAILABLE.into())
            } else {
                Ok(())
            };
        };
        self.finish_operation_by_id(op_id, ticket, tool, outcome)
    }

    /// Atomically settle an operation by its immutable `AUTOINCREMENT` ID in a
    /// single SQLite transaction (P0-05B, NEW-P1-02). If the original operation
    /// row was deleted (e.g. via regeneration), this is a safe no-op and never
    /// touches any successor operation on a reused `lines.id`.
    /// Retain an already-verified non-unknown terminal outcome when synchronous
    /// SQLite settlement temporarily fails (e.g. write-lock busy timeout) so
    /// subsequent stop or receipt processing reconciles durably instead of
    /// promoting `OutcomeUnknown` (`R24-P2-04`).
    pub(crate) fn defer_verified_settlement(&self, op_id: i64, tool: &str, outcome: Outcome) {
        if outcome == Outcome::Unknown || op_id <= 0 {
            return;
        }
        self.pending_verified_settlements
            .borrow_mut()
            .insert(op_id, (tool.to_owned(), outcome));
    }

    /// Best-effort durable reconciliation of any deferred verified settlements
    /// once SQLite lock contention clears (`R24-P2-04`).
    pub(crate) fn flush_deferred_verified_settlements(&self) {
        let entries: Vec<(i64, String, Outcome)> = self
            .pending_verified_settlements
            .borrow()
            .iter()
            .map(|(&id, (tool, out))| (id, tool.clone(), *out))
            .collect();
        for (op_id, tool, outcome) in entries {
            if self
                .settle_verified_operation_by_id(op_id, &tool, outcome)
                .is_ok()
            {
                self.pending_verified_settlements
                    .borrow_mut()
                    .remove(&op_id);
                if outcome == Outcome::NotDispatched {
                    self.deferred_not_dispatched_committed
                        .borrow_mut()
                        .push(op_id);
                }
            }
        }
        self.flush_deferred_outbound_cleanups();
    }

    pub(crate) fn has_pending_verified_settlements(&self) -> bool {
        !self.pending_verified_settlements.borrow().is_empty()
    }

    pub(crate) fn has_pending_not_dispatched_reconciles(&self) -> bool {
        !self.deferred_not_dispatched_committed.borrow().is_empty()
    }

    pub(crate) fn take_committed_deferred_not_dispatched(&self) -> Vec<i64> {
        std::mem::take(&mut *self.deferred_not_dispatched_committed.borrow_mut())
    }

    pub(crate) fn requeue_committed_deferred_not_dispatched(&self, op_id: i64) {
        let mut list = self.deferred_not_dispatched_committed.borrow_mut();
        if !list.contains(&op_id) {
            list.push(op_id);
        }
    }

    pub(crate) fn finish_operation_by_id(
        &self,
        op_id: i64,
        ticket: u64,
        tool: &str,
        outcome: Outcome,
    ) -> Result<()> {
        self.flush_deferred_verified_settlements();
        let now = Utc::now().timestamp_millis();
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let existing: Option<(i64, String, Option<String>)> = tx
            .query_row(
                "SELECT line, tool, outcome FROM native_operations WHERE id=?",
                [op_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_error)?;
        let Some((line, row_tool, current_outcome)) = existing else {
            // Row deleted (e.g. regeneration) — never touch a successor row!
            self.clear_dispatched_side_effect_in_memory(op_id);
            return Ok(());
        };
        if row_tool != tool {
            return Err(UNAVAILABLE.into());
        }
        // Enforce authoritative (op_id, ticket, line, tool) ownership for EVERY
        // outcome including `Unknown` (P0-08, R6-P1-08):
        // - If `ticket` is currently active, its line must match `line`.
        // - If `operation_tickets` recorded the originating `(ticket, line)`, it
        //   must match `ticket` and `line` (allowing genuine late `Unknown`
        //   settlement after `stop_thread` while rejecting arbitrary unmapped tickets).
        let recorded_owner: Option<(i64, i64)> = tx
            .query_row(
                "SELECT ticket, line FROM operation_tickets WHERE operation_id=?",
                [op_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_error)?;
        if let Some((owner_ticket, owner_line)) = recorded_owner
            && (owner_ticket != ticket as i64 || owner_line != line)
        {
            return Err(UNAVAILABLE.into());
        }
        match self.line_for_ticket(ticket) {
            Some(expected_line) if expected_line != line => return Err(UNAVAILABLE.into()),
            None if recorded_owner.is_none() => return Err(UNAVAILABLE.into()),
            _ => {}
        }
        let already_uncertain: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM operation_uncertain WHERE operation_id=?)",
                [op_id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        // Once an operation is durably marked uncertain, ONLY a trusted `NotDispatched`
        // proof may clear it; a late `Ok` receipt MUST NEVER overwrite `outcome` to `'ok'`
        // (`R8-P0-05`).
        if already_uncertain && !matches!(outcome, Outcome::NotDispatched | Outcome::Unknown) {
            if current_outcome.is_none() || current_outcome.as_deref() == Some("cancelled") {
                tx.execute(
                    "UPDATE native_operations SET outcome='failed',duration=max(0,?-started)
                     WHERE id=?",
                    params![now, op_id],
                )
                .map_err(db_error)?;
            }
            tx.commit().map_err(db_error)?;
            return Ok(());
        }
        let tag = match outcome {
            Outcome::Ok => "ok",
            Outcome::Failed
            | Outcome::NotDispatched
            | Outcome::ConfirmedRejected
            | Outcome::Unknown => "failed",
            Outcome::Denied => "denied",
        };
        if current_outcome.is_none() {
            let n = tx
                .execute(
                    "UPDATE native_operations SET outcome=?,duration=max(0,?-started)
                     WHERE id=? AND outcome IS NULL",
                    params![tag, now, op_id],
                )
                .map_err(db_error)?;
            if n != 1 && outcome != Outcome::Unknown {
                return Err(UNAVAILABLE.into());
            }
        } else if outcome == Outcome::Unknown && current_outcome.as_deref() == Some("cancelled") {
            tx.execute(
                "UPDATE native_operations SET outcome='failed',duration=max(0,?-started)
                 WHERE id=? AND outcome='cancelled'",
                params![now, op_id],
            )
            .map_err(db_error)?;
        } else if outcome == Outcome::NotDispatched {
            // Trusted `NotDispatched` proof MUST reconcile even if Stop previously wrote
            // `outcome='failed'` + `operation_uncertain` + `OUTCOME_UNKNOWN_STOP` and
            // retired the run (`R6-P1-06`). Ownership `(owner_ticket, owner_line)` was
            // already verified above.
            if current_outcome.as_deref() == Some("cancelled") {
                tx.execute(
                    "UPDATE native_operations SET outcome='failed',duration=max(0,?-started)
                     WHERE id=? AND outcome='cancelled'",
                    params![now, op_id],
                )
                .map_err(db_error)?;
            }
        } else if outcome != Outcome::Unknown && current_outcome.as_deref() == Some(tag) {
            // Idempotent settlement for operations already durably settled at verified
            // receipt arrival or transition to disclosure review (`R3-P1-06`, `R22-P2-06`, `R12-P1-01`).
            self.clear_dispatched_side_effect_in_memory(op_id);
            return Ok(());
        } else if !self.runs.iter().any(|r| r.ticket == ticket) {
            return Ok(());
        } else {
            return Err(UNAVAILABLE.into());
        }
        if matches!(
            outcome,
            Outcome::NotDispatched | Outcome::Denied | Outcome::ConfirmedRejected
        ) {
            if outcome == Outcome::NotDispatched {
                Self::reconcile_not_dispatched_in(&tx, op_id, line)?;
            } else {
                tx.execute(
                    "DELETE FROM operation_dispatched WHERE operation_id=?",
                    [op_id],
                )
                .map_err(db_error)?;
            }
            let remaining: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM operation_dispatched WHERE operation_id=?",
                    [op_id],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if remaining != 0 {
                return Err(UNAVAILABLE.into());
            }
        } else if outcome == Outcome::Unknown {
            tx.execute(
                "INSERT OR IGNORE INTO operation_uncertain(operation_id,line,tool,created) VALUES(?,?,?,?)",
                params![op_id, line, tool, now],
            )
            .map_err(db_error)?;
            tx.execute(
                "INSERT OR IGNORE INTO uncertain_lines(line,created) VALUES(?,?)",
                params![line, now],
            )
            .map_err(db_error)?;
            let persisted: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM operation_uncertain WHERE operation_id=?1)
                        AND EXISTS(SELECT 1 FROM uncertain_lines WHERE line=?2)",
                    params![op_id, line],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if !persisted {
                return Err("未能持久化不确定终态标记。".into());
            }
            tx.execute(
                "UPDATE lines SET state=?1
                 WHERE id=?2 AND state IN ('','已停止生成','上次生成意外中断')",
                params![OUTCOME_UNKNOWN_STOP, line],
            )
            .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)?;
        if outcome == Outcome::Unknown {
            self.note_uncertain_line_in_memory(line);
        } else {
            self.clear_dispatched_side_effect_in_memory(op_id);
        }
        Ok(())
    }

    /// After a late `Outcome::NotDispatched` reconciliation clears false `OUTCOME_UNKNOWN_STOP`
    /// in SQLite, refresh ONLY the exact matching line in `self.lines` by immutable `line_id`
    /// (NEVER `self.lines.last_mut()`, which could belong to a successor turn with its own
    /// genuine uncertainty — `R6-P1-06`, `R7-P1-08`) and report `Ok(Some((line_id, still_uncertain)))`,
    /// `Ok(None)` when the row no longer exists, or `Err(_)` on transient SQLite read error so
    /// deferred reconciliation retries instead of dropping the op (`R9-P1-02`).
    /// Re-evaluate temporary Stop quarantine for `thread_id` (`R11-P1-05`, `R12-P1-06`):
    /// clears quarantine ONLY when zero `'live'` lines, zero unresolved/uncertain side-effect
    /// operations, and zero pending terminal repairs remain on that thread.
    pub(crate) fn try_clear_stop_quarantine_for_thread(&self, thread_id: i64) -> Result<bool> {
        if !self.stop_quarantined_threads.borrow().contains(&thread_id) {
            return Ok(false);
        }
        let has_other_live: i64 = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM lines WHERE thread = ?1 AND state = 'live')",
                [thread_id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        let has_other_uncertain: i64 = self
            .db
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM operation_uncertain u
                    JOIN lines l ON l.id = u.line
                    WHERE l.thread = ?1
                    UNION ALL
                    SELECT 1 FROM operation_dispatched d
                    JOIN lines l ON l.id = d.line
                    JOIN native_operations o ON o.id = d.operation_id
                    WHERE l.thread = ?1 AND d.side_effect = 1
                      AND (o.outcome IS NULL OR o.outcome <> 'ok')
                    UNION ALL
                    SELECT 1 FROM uncertain_lines ul
                    JOIN lines l ON l.id = ul.line
                    WHERE l.thread = ?1
                )",
                [thread_id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        let has_pending_repair = self
            .pending_terminal_repairs
            .borrow()
            .iter()
            .any(|r| r.thread == thread_id);
        if has_other_live == 0 && has_other_uncertain == 0 && !has_pending_repair {
            self.stop_quarantined_threads
                .borrow_mut()
                .remove(&thread_id);
            return Ok(true);
        }
        Ok(false)
    }

    pub(crate) fn refresh_after_not_dispatched_reconcile(
        &mut self,
        op_id: i64,
    ) -> Result<Option<(i64, bool)>> {
        let Some((line_id, thread_id)) = self
            .db
            .query_row(
                "SELECT o.line, l.thread FROM native_operations o
                 JOIN lines l ON l.id = o.line
                 WHERE o.id = ?1",
                [op_id],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()
            .map_err(db_error)?
        else {
            return Ok(None);
        };
        let still_uncertain = self.has_uncertain_operation(line_id)?;
        if !still_uncertain {
            self.clear_uncertain_line_in_memory(line_id);
            if self.selected == thread_id
                && let Some(target_line) = self.lines.iter_mut().find(|l| l.id == line_id)
                && target_line.state == OUTCOME_UNKNOWN_STOP
            {
                target_line.state = "已停止生成".into();
            }
            // Clear temporary Stop quarantine when late `NotDispatched` removes the sole
            // uncertainty on this thread AND no `'live'` rows, other uncertain ops, or
            // pending terminal repairs remain (`R11-P1-05`, `R12-P1-06`). If a successor
            // turn is currently `'live'`, `Store::finish_inner` re-evaluates quarantine on
            // its completion!
            let _ = self.try_clear_stop_quarantine_for_thread(thread_id)?;
        }
        Ok(Some((line_id, still_uncertain)))
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn mark_operation_dispatched(
        &self,
        op_id: i64,
        ticket: u64,
        tool: &str,
        side_effect: bool,
    ) -> Result<()> {
        let line = self
            .runs
            .iter()
            .find(|r| r.ticket == ticket)
            .ok_or("会话状态已失效，无法记录派发状态。")?
            .row;
        let exists: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM native_operations WHERE id=? AND line=? AND tool=? AND outcome IS NULL)",
                params![op_id, line, tool],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if !exists {
            return Err("未找到对应的待执行操作记录，已阻止派发。".into());
        }
        let changed = self
            .db
            .execute(
                "INSERT OR REPLACE INTO operation_dispatched(operation_id,line,tool,side_effect,dispatched_at) VALUES(?,?,?,?,?)",
                params![op_id, line, tool, i64::from(side_effect), Utc::now().timestamp_millis()],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err("未能持久化派发状态，已阻止执行。".into());
        }
        let persisted: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM operation_dispatched WHERE operation_id=? AND line=? AND tool=?)",
                params![op_id, line, tool],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if !persisted {
            return Err("派发状态持久化校验失败，已阻止执行。".into());
        }
        if side_effect {
            self.note_dispatched_side_effect_in_memory(line, op_id);
        }
        Ok(())
    }

    pub(crate) fn mark_pending_dispatched_for_ticket(
        &self,
        ticket: u64,
        tool: &str,
        side_effect: bool,
    ) -> Result<()> {
        let line = self
            .runs
            .iter()
            .find(|r| r.ticket == ticket)
            .ok_or("会话状态已失效，无法记录派发状态。")?
            .row;
        self.mark_pending_dispatched_for_line(line, tool, side_effect)?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn mark_pending_dispatched_for_thread(
        &self,
        thread_public: &str,
        tool: &str,
        side_effect: bool,
    ) -> Result<()> {
        self.mark_pending_dispatched_for_thread_with_tab(
            thread_public,
            tool,
            side_effect,
            None,
            None,
            None,
        )
    }

    pub(crate) fn mark_pending_dispatched_for_thread_with_tab(
        &self,
        thread_public: &str,
        tool: &str,
        side_effect: bool,
        tab_id: Option<i64>,
        origin_peer: Option<&str>,
        navigation_key: Option<&str>,
    ) -> Result<()> {
        let thread_id = self.host_id(thread_public, false)?;
        let run = self
            .runs
            .iter()
            .find(|r| r.thread == thread_id)
            .ok_or("未找到活跃会话，无法记录派发状态。")?;
        let op_id = self.mark_pending_dispatched_for_line(run.row, tool, side_effect)?;
        if let Some(tid) = tab_id.filter(|&id| id > 0) {
            let safe_peer = origin_peer.map(str::trim).filter(|s| !s.is_empty());
            let safe_nav = navigation_key.map(str::trim).filter(|s| !s.is_empty());
            let _ = self.db.execute(
                "INSERT OR REPLACE INTO operation_targets(operation_id,line,tab_id,origin_peer,navigation_key) VALUES(?,?,?,?,?)",
                params![op_id, run.row, tid, safe_peer, safe_nav],
            );
        }
        Ok(())
    }

    fn mark_pending_dispatched_for_line(
        &self,
        line: i64,
        tool: &str,
        side_effect: bool,
    ) -> Result<i64> {
        let op_id: i64 = self
            .db
            .query_row(
                "SELECT id FROM native_operations WHERE line=? AND tool=? AND outcome IS NULL ORDER BY id DESC LIMIT 1",
                params![line, tool],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?
            .ok_or("未找到对应的待执行操作记录，已阻止派发。")?;
        let changed = self
            .db
            .execute(
                "INSERT OR REPLACE INTO operation_dispatched(operation_id,line,tool,side_effect,dispatched_at) VALUES(?,?,?,?,?)",
                params![op_id, line, tool, i64::from(side_effect), Utc::now().timestamp_millis()],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err("未能持久化派发状态，已阻止执行。".into());
        }
        let persisted: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM operation_dispatched WHERE operation_id=? AND line=? AND tool=?)",
                params![op_id, line, tool],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if !persisted {
            return Err("派发状态持久化校验失败，已阻止执行。".into());
        }
        if side_effect {
            self.note_dispatched_side_effect_in_memory(line, op_id);
        }
        Ok(op_id)
    }

    /// Atomically settle the exact operation ID as `ok` and clear its in-flight
    /// dispatch marker BEFORE entering post-execution disclosure review (R3-P1-06).
    /// Fails closed on missing `op_id`, zero affected rows, or read-back mismatch.
    pub(crate) fn settle_operation_ok_by_id(
        &self,
        op_id: i64,
        ticket: u64,
        tool: &str,
    ) -> Result<()> {
        if op_id <= 0 {
            return Err("缺少有效的操作编号，无法确认保存执行状态。".into());
        }
        let line = self
            .line_for_ticket(ticket)
            .ok_or("会话状态已失效，无法确认保存执行状态。")?;
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let existing: Option<(i64, String, Option<String>)> = tx
            .query_row(
                "SELECT line, tool, outcome FROM native_operations WHERE id=?",
                [op_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_error)?;
        let Some((row_line, row_tool, current_outcome)) = existing else {
            return Err("未找到对应的操作记录，已阻止进入核对。".into());
        };
        if row_line != line || row_tool != tool || current_outcome.is_some() {
            return Err("操作记录状态不匹配，已阻止进入核对。".into());
        }
        let now = Utc::now().timestamp_millis();
        let changed = tx
            .execute(
                "UPDATE native_operations SET outcome='ok',duration=max(0,?-started)
                 WHERE id=? AND outcome IS NULL",
                params![now, op_id],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err("未能落盘工具执行完成状态。".into());
        }
        let persisted: Option<String> = tx
            .query_row(
                "SELECT outcome FROM native_operations WHERE id=?",
                [op_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if persisted.as_deref() != Some("ok") {
            return Err("工具执行完成状态持久化校验失败。".into());
        }
        tx.execute(
            "DELETE FROM operation_dispatched WHERE operation_id=?",
            [op_id],
        )
        .map_err(db_error)?;
        let still_dispatched: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM operation_dispatched WHERE operation_id=?)",
                [op_id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if still_dispatched {
            return Err("未能清理已完成的派发标记。".into());
        }
        tx.commit().map_err(db_error)?;
        self.clear_dispatched_side_effect_in_memory(op_id);
        Ok(())
    }

    /// Cleanly settle a proven-unsent operation cancelled between dispatch
    /// journaling and actual wire/executor handoff (`R29-P2-01`). Reuses verified
    /// `Outcome::NotDispatched` settlement (which verifies `operation_dispatched`
    /// deletion) and retains deferred settlement fallback if SQLite ignores or
    /// blocks deletion so terminal reconciliation never promotes false `OutcomeUnknown`.
    pub(crate) fn settle_unsent_dispatch(&self, op_id: i64, tool: &str) {
        if op_id <= 0 {
            return;
        }
        if self
            .settle_verified_operation_by_id(op_id, tool, Outcome::NotDispatched)
            .is_err()
        {
            self.defer_verified_settlement(op_id, tool, Outcome::NotDispatched);
        }
    }

    pub(crate) fn delete_unsent_outbound_dispatch(&self, call_id: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM outbound_dispatched WHERE call_id=?", [call_id])
            .map_err(db_error)?;
        let remaining: i64 = self
            .db
            .query_row(
                "SELECT COUNT(*) FROM outbound_dispatched WHERE call_id=?",
                [call_id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if remaining != 0 {
            return Err(UNAVAILABLE.into());
        }
        Ok(())
    }

    /// Cleanly delete a proven-unsent outbound dispatch audit record and retain a
    /// deferred cleanup retry if SQLite blocks or silently ignores deletion (`R30-P2-02`).
    pub(crate) fn settle_unsent_outbound_dispatch(&self, call_id: &str) {
        if call_id.is_empty() {
            return;
        }
        if self.delete_unsent_outbound_dispatch(call_id).is_err() {
            self.pending_unsent_outbound_cleanups
                .borrow_mut()
                .insert(call_id.to_owned());
        } else {
            self.pending_unsent_outbound_cleanups
                .borrow_mut()
                .remove(call_id);
        }
    }

    /// Best-effort durable reconciliation of any deferred unsent outbound cleanups (`R30-P2-02`).
    pub(crate) fn flush_deferred_outbound_cleanups(&self) {
        let pending: Vec<String> = self
            .pending_unsent_outbound_cleanups
            .borrow()
            .iter()
            .cloned()
            .collect();
        for call_id in pending {
            if self.delete_unsent_outbound_dispatch(&call_id).is_ok() {
                self.pending_unsent_outbound_cleanups
                    .borrow_mut()
                    .remove(&call_id);
            }
        }
    }

    /// Atomically promote and verify `operation_uncertain` + `uncertain_lines`
    /// inside an already-acquired SQLite write transaction after all deferred
    /// verified settlements have been flushed in that same transaction (`P0-G`, `R24-P2-04`).
    pub(crate) fn ensure_dispatched_uncertainty_for_line_in(
        conn: &Connection,
        line: i64,
    ) -> Result<bool> {
        let mut stmt = conn
            .prepare(
                "SELECT o.id, o.tool FROM native_operations o
                 JOIN operation_dispatched d ON d.operation_id = o.id
                 WHERE o.line = ?1 AND d.side_effect = 1
                   AND (o.outcome IS NULL OR o.outcome <> 'ok')",
            )
            .map_err(db_error)?;
        let rows: Vec<(i64, String)> = stmt
            .query_map([line], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        drop(stmt);
        if rows.is_empty() {
            return Self::has_uncertain_operation_in(conn, line);
        }
        let now = Utc::now().timestamp_millis();
        for (op_id, tool) in &rows {
            conn.execute(
                "INSERT OR IGNORE INTO operation_uncertain(operation_id,line,tool,created) VALUES(?,?,?,?)",
                params![op_id, line, tool, now],
            )
            .map_err(db_error)?;
            conn.execute(
                "INSERT OR IGNORE INTO uncertain_lines(line,created) VALUES(?,?)",
                params![line, now],
            )
            .map_err(db_error)?;
            let persisted: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM operation_uncertain WHERE operation_id=?1)
                        AND EXISTS(SELECT 1 FROM uncertain_lines WHERE line=?2)",
                    params![op_id, line],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if !persisted {
                return Err("停止会话时未能持久化未确认终态防重放标记。".into());
            }
            conn.execute(
                "UPDATE native_operations SET outcome='failed', duration=max(0,?-started)
                 WHERE id=? AND (outcome IS NULL OR outcome='cancelled')",
                params![now, op_id],
            )
            .map_err(db_error)?;
        }
        Ok(true)
    }

    pub(crate) fn has_uncertain_operation_in(conn: &Connection, line: i64) -> Result<bool> {
        conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM operation_uncertain WHERE line=?1
                UNION ALL
                SELECT 1 FROM uncertain_lines WHERE line=?1
                UNION ALL
                SELECT 1 FROM operation_dispatched d
                JOIN native_operations o ON o.id = d.operation_id
                WHERE d.line=?1 AND d.side_effect=1
                  AND (o.outcome IS NULL OR o.outcome <> 'ok')
                UNION ALL
                SELECT 1 FROM lines
                WHERE id=?1 AND (state=?2 OR instr(state, ?2) > 0)
             )",
            params![line, OUTCOME_UNKNOWN_STOP],
            |r| r.get(0),
        )
        .map_err(db_error)
    }

    /// Durably journal an authenticated outbound MCP browser dispatch against
    /// its outbound lease/call identity (R3-P1-08).
    pub(crate) fn record_outbound_dispatched(
        &self,
        call_id: &str,
        lease_thread: &str,
        tool: &str,
        side_effect: bool,
    ) -> Result<()> {
        self.flush_deferred_outbound_cleanups();
        self.pending_unsent_outbound_cleanups
            .borrow_mut()
            .remove(call_id);
        let changed = self
            .db
            .execute(
                "INSERT OR REPLACE INTO outbound_dispatched(call_id,lease_thread,tool,side_effect,dispatched_at) VALUES(?,?,?,?,?)",
                params![
                    call_id,
                    lease_thread,
                    tool,
                    i64::from(side_effect),
                    Utc::now().timestamp_millis()
                ],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err("未能持久化外部助手派发状态，已阻止执行。".into());
        }
        let persisted: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM outbound_dispatched WHERE call_id=? AND lease_thread=? AND tool=?)",
                params![call_id, lease_thread, tool],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if !persisted {
            return Err("外部助手派发状态持久化校验失败，已阻止执行。".into());
        }
        Ok(())
    }

    /// Promote an unresolved operation to durable `OutcomeUnknown` by immutable `op_id`
    /// (`R5-P1-02`), refusing to overwrite any already-verified non-unknown outcome!
    pub(crate) fn mark_operation_uncertain_by_id(
        &self,
        op_id: i64,
        ticket: u64,
        tool: &str,
    ) -> Result<()> {
        let Some(line) = self.line_for_ticket(ticket) else {
            return Ok(());
        };
        let now = Utc::now().timestamp_millis();
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let already_verified: Option<bool> = tx
            .query_row(
                "SELECT (outcome IS NOT NULL AND outcome != 'cancelled')
                        AND NOT EXISTS(SELECT 1 FROM operation_dispatched WHERE operation_id=?1)
                        AND NOT EXISTS(SELECT 1 FROM operation_uncertain WHERE operation_id=?1)
                 FROM native_operations WHERE id=?1 AND line=?2",
                params![op_id, line],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        let Some(is_verified) = already_verified else {
            tx.commit().map_err(db_error)?;
            return Ok(());
        };
        if is_verified {
            tx.commit().map_err(db_error)?;
            return Ok(());
        }
        tx.execute(
            "INSERT OR IGNORE INTO operation_uncertain(operation_id,line,tool,created) VALUES(?,?,?,?)",
            params![op_id, line, tool, now],
        )
        .map_err(db_error)?;
        tx.execute(
            "INSERT OR IGNORE INTO uncertain_lines(line,created) VALUES(?,?)",
            params![line, now],
        )
        .map_err(db_error)?;
        let persisted: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM operation_uncertain WHERE operation_id=?1)
                    AND EXISTS(SELECT 1 FROM uncertain_lines WHERE line=?2)",
                params![op_id, line],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if !persisted {
            return Err("未能持久化不确定终态标记。".into());
        }
        tx.commit().map_err(db_error)?;
        self.note_uncertain_line_in_memory(line);
        Ok(())
    }

    pub(crate) fn mark_operation_uncertain(&self, ticket: u64, tool: &str) -> Result<()> {
        let Some(line) = self.line_for_ticket(ticket) else {
            return Ok(());
        };
        let now = Utc::now().timestamp_millis();
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let op_row: Option<(i64, bool)> = tx
            .query_row(
                "SELECT id,
                        (outcome IS NOT NULL AND outcome != 'cancelled')
                        AND NOT EXISTS(SELECT 1 FROM operation_dispatched WHERE operation_id=native_operations.id)
                        AND NOT EXISTS(SELECT 1 FROM operation_uncertain WHERE operation_id=native_operations.id)
                 FROM native_operations WHERE line=? AND tool=? ORDER BY id DESC LIMIT 1",
                params![line, tool],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_error)?;
        if let Some((op_id, is_verified)) = op_row {
            if is_verified {
                tx.commit().map_err(db_error)?;
                return Ok(());
            }
            tx.execute(
                "INSERT OR IGNORE INTO operation_uncertain(operation_id,line,tool,created) VALUES(?,?,?,?)",
                params![op_id, line, tool, now],
            )
            .map_err(db_error)?;
            tx.execute(
                "INSERT OR IGNORE INTO uncertain_lines(line,created) VALUES(?,?)",
                params![line, now],
            )
            .map_err(db_error)?;
            let persisted: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM operation_uncertain WHERE operation_id=?1)
                        AND EXISTS(SELECT 1 FROM uncertain_lines WHERE line=?2)",
                    params![op_id, line],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if !persisted {
                return Err("未能持久化不确定终态标记。".into());
            }
        }
        tx.commit().map_err(db_error)?;
        self.note_uncertain_line_in_memory(line);
        Ok(())
    }

    pub(crate) fn has_uncertain_operation(&self, line: i64) -> Result<bool> {
        self.flush_deferred_verified_settlements();
        let persisted_uncertain: bool = self
            .db
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM operation_uncertain WHERE line=?1
                    UNION ALL
                    SELECT 1 FROM uncertain_lines WHERE line=?1
                    UNION ALL
                    SELECT 1 FROM lines
                    WHERE id=?1 AND (state=?2 OR instr(state, ?2) > 0)
                 )",
                params![line, OUTCOME_UNKNOWN_STOP],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if persisted_uncertain {
            return Ok(true);
        }
        // Check remaining unresolved dispatched side-effect operations, excluding
        // any op whose verified safe outcome (`Ok` / `NotDispatched` / `Denied`) is
        // already held in `pending_verified_settlements` awaiting SQLite unlock (`R24-P2-04`).
        let mut stmt = self
            .db
            .prepare(
                "SELECT o.id FROM operation_dispatched d
                 JOIN native_operations o ON o.id = d.operation_id
                 WHERE d.line=?1 AND d.side_effect=1
                   AND (o.outcome IS NULL OR o.outcome <> 'ok')",
            )
            .map_err(db_error)?;
        let deferred = self.pending_verified_settlements.borrow();
        let any_unresolved = stmt
            .query_map([line], |r| r.get::<_, i64>(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?
            .into_iter()
            .any(|op_id| {
                !matches!(
                    deferred.get(&op_id).map(|(_, out)| *out),
                    Some(
                        Outcome::Ok
                            | Outcome::NotDispatched
                            | Outcome::Denied
                            | Outcome::ConfirmedRejected,
                    )
                )
            });
        Ok(any_unresolved)
    }

    /// Originating browser `(tab_id, origin_peer, navigation_key)` for an uncertain operation.
    pub(crate) fn uncertain_operation_target_result(
        &self,
        line: i64,
    ) -> Result<Option<OperationTarget>> {
        let Some(uncertain_op_id) = self
            .db
            .query_row(
                "SELECT o.id FROM native_operations o
                 LEFT JOIN operation_uncertain u ON u.operation_id = o.id
                 LEFT JOIN operation_dispatched d ON d.operation_id = o.id
                 WHERE o.line = ?1
                   AND (u.operation_id IS NOT NULL
                        OR (d.side_effect = 1 AND (o.outcome IS NULL OR o.outcome <> 'ok')))
                 ORDER BY o.id DESC
                 LIMIT 1",
                [line],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map_err(db_error)?
        else {
            return Ok(None);
        };
        Ok(self
            .db
            .query_row(
                "SELECT tab_id, origin_peer, navigation_key FROM operation_targets WHERE operation_id = ?1",
                [uncertain_op_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(db_error)?
            .filter(|(id, _, _)| *id > 0))
    }

    pub(crate) fn uncertain_operation_target(&self, line: i64) -> Option<OperationTarget> {
        self.uncertain_operation_target_result(line).ok().flatten()
    }

    pub(crate) fn has_uncertain_for_ticket(&self, ticket: u64) -> bool {
        // Fail closed on SQLite error while checking uncertainty for an active ticket (`R19-P1-07`).
        self.line_for_ticket(ticket)
            .is_some_and(|line| self.has_uncertain_operation(line).unwrap_or(true))
    }

    pub(crate) fn record_diagnostic(
        &self,
        ticket: Option<u64>,
        event: &DiagnosticEvent,
    ) -> Result<()> {
        let line = ticket.and_then(|t| self.runs.iter().find(|r| r.ticket == t).map(|r| r.row));
        self.insert_diagnostic_row(line, event)
    }

    fn insert_diagnostic_row(&self, line: Option<i64>, event: &DiagnosticEvent) -> Result<()> {
        let digest_hex = event
            .tool_name_for_digest
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|name| tool_digest(&self.diagnostic_key, name));
        self.db
            .execute(
                "INSERT INTO native_diagnostics(
                    line,created,entry_surface,delivery_mode,routing_reason,stage,
                    toolset_version,provider,round,error_code,tool_category,tool_digest
                ) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                params![
                    line,
                    Utc::now().timestamp_millis(),
                    event.entry_surface.as_str(),
                    event.delivery_mode.as_str(),
                    event.routing_reason.as_str(),
                    event.stage.as_str(),
                    sanitize_slug(event.toolset_version),
                    sanitize_slug(event.provider),
                    event.round,
                    sanitize_slug(event.error_code),
                    sanitize_slug(event.tool_category),
                    digest_hex,
                ],
            )
            .map_err(db_error)?;
        Ok(())
    }

    /// Non-blocking diagnostic persistence for GPUI event pumps (`R7-P1-07`): uses
    /// `busy_timeout = 0` so SQLite write contention NEVER stalls the UI thread for 5s,
    /// buffering transient busy writes in memory and flushing them once contention clears.
    pub(crate) fn record_diagnostic_nonblocking(
        &mut self,
        ticket: Option<u64>,
        event: &DiagnosticEvent,
    ) {
        let line = ticket.and_then(|t| self.runs.iter().find(|r| r.ticket == t).map(|r| r.row));
        self.with_nonblocking_busy_timeout(|db| {
            let mut pending = db.pending_diagnostics.borrow_mut();
            while let Some((p_line, p_ev)) = pending.front() {
                if db.insert_diagnostic_row(*p_line, p_ev).is_ok() {
                    pending.pop_front();
                } else {
                    break;
                }
            }
            if db.insert_diagnostic_row(line, event).is_err() {
                if pending.len() >= 256 {
                    pending.pop_front();
                }
                pending.push_back((line, event.clone()));
            }
        });
    }

    pub(crate) fn flush_pending_diagnostics_nonblocking(&mut self) {
        self.with_nonblocking_busy_timeout(|db| {
            let mut pending = db.pending_diagnostics.borrow_mut();
            while let Some((p_line, p_ev)) = pending.front() {
                if db.insert_diagnostic_row(*p_line, p_ev).is_ok() {
                    pending.pop_front();
                } else {
                    break;
                }
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn read_diagnostics(&self, limit: usize) -> Result<Vec<Value>> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT id,line,created,entry_surface,delivery_mode,routing_reason,stage,
                        toolset_version,provider,round,error_code,tool_category,tool_digest
                 FROM native_diagnostics ORDER BY id DESC LIMIT ?",
            )
            .map_err(db_error)?;
        stmt.query_map([limit as i64], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "line": r.get::<_, Option<i64>>(1)?,
                "created_at": iso(r.get(2)?),
                "entry_surface": r.get::<_, String>(3)?,
                "delivery_mode": r.get::<_, String>(4)?,
                "routing_reason": r.get::<_, String>(5)?,
                "stage": r.get::<_, String>(6)?,
                "toolset_version": r.get::<_, String>(7)?,
                "provider": r.get::<_, String>(8)?,
                "round": r.get::<_, u32>(9)?,
                "error_code": r.get::<_, String>(10)?,
                "tool_category": r.get::<_, String>(11)?,
                "tool_digest": r.get::<_, Option<String>>(12)?,
            }))
        })
        .map_err(db_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_error)
    }
    #[cfg(test)]
    pub(crate) fn count_outbound_dispatched_for_test(&self, call_id: &str, tool: &str) -> i64 {
        self.db
            .query_row(
                "SELECT count(*) FROM outbound_dispatched WHERE call_id=? AND tool=?",
                params![call_id, tool],
                |r| r.get(0),
            )
            .unwrap()
    }

    #[cfg(test)]
    pub(crate) fn raw_operation_outcome_for_test(&self, op_id: i64) -> Option<String> {
        self.db
            .query_row(
                "SELECT outcome FROM native_operations WHERE id=?",
                [op_id],
                |r| r.get(0),
            )
            .optional()
            .unwrap()
            .flatten()
    }

    pub(crate) fn history_request(&self, m: &Value) -> Value {
        match self.read_operations(m) {
            Ok(v) => v,
            Err(e) => error(
                m,
                match e.as_str() {
                    INVALID => INVALID,
                    TOO_LARGE => TOO_LARGE,
                    _ => UNAVAILABLE,
                },
            ),
        }
    }
    fn read_operations(&self, m: &Value) -> Result<Value> {
        let from = bound(m, "from", i64::MIN)?;
        let to = bound(m, "to", i64::MAX)?;
        if from > to {
            return Err(INVALID.into());
        }
        let thread = filter(m, "thread_id")?;
        let tool = filter(m, "tool_name")?.trim();
        let keyword = filter(m, "keyword")?;
        let event = filter(m, "event_id")?;
        let query = m["type"] == "history.query";
        let failures = m["type"] == "history.failure_events";
        let offset = if query { count(m, "offset", 0)? } else { 0 };
        let limit = if query {
            count(m, "limit", 100)?.clamp(1, 500)
        } else {
            4097
        };
        let mut stmt=self.db.prepare("SELECT o.id,h.public_id,m.public_id,o.call,o.tool,o.started,o.duration,
            CASE WHEN u.operation_id IS NOT NULL THEN 'outcome_unknown' ELSE o.outcome END,
            CASE WHEN l.id=(SELECT max(id) FROM lines WHERE thread=l.thread AND user=0) THEN 'current_execution'
            ELSE 'execution_superseded' END
            FROM native_operations o JOIN host_messages m ON o.line=m.line
            JOIN lines l ON l.id=m.line JOIN host_threads h ON m.thread=h.thread
            LEFT JOIN operation_uncertain u ON u.operation_id=o.id
            WHERE o.outcome IS NOT NULL AND o.started BETWEEN ?1 AND ?2
            AND (?3='' OR h.public_id=?3)
            AND (?4='' OR CASE WHEN ?5 THEN instr(lower(o.tool),lower(?4))>0 ELSE o.tool=?4 END)
            AND instr(lower(o.tool),lower(?6))>0
            ORDER BY o.started DESC,o.id DESC LIMIT ?7 OFFSET ?8").map_err(db_error)?;
        let mut rows=stmt.query_map(params![from.max(cutoff()),to,thread,tool,failures,keyword,limit,offset],|r|{
            let outcome:String=r.get(7)?;
            let ok=outcome=="ok";
            let (class,stage)=match outcome.as_str(){
                "denied"=>(Some("denied"),Some("confirmation")),
                "cancelled"=>(Some("cancelled"),Some("execution")),
                "outcome_unknown"=>(Some("outcome_unknown"),Some("execution")),
                "failed"=>(Some("unknown"),Some("execution")),
                _=>(None,None),
            };
            let mut v=json!({"id":r.get::<_,i64>(0)?,"thread_id":r.get::<_,String>(1)?,
                "execution_id":r.get::<_,String>(2)?,"tool_call_id":r.get::<_,String>(3)?,"tool_name":r.get::<_,String>(4)?,
                "created_at":iso(r.get(5)?),"duration_ms":r.get::<_,i64>(6)?,"success":ok,"outcome":outcome,
                "failure_class":class,"stage":stage,"error_code":null,"error_code_known":false,
                "error_code_fingerprint":null,"error_fingerprint":null,"run_id":null,"worker_id":null,"tab_id":null,"attribution":"correlated"});
            if query{
                v["success"]=json!(u8::from(ok));
                v["params"]=json!("{}");v["result_summary"]=json!("");v["error"]=Value::Null;
            }
            if failures{v["terminal_source"]=json!(r.get::<_,String>(8)?);}
            Ok(v)
        }).map_err(db_error)?.collect::<rusqlite::Result<Vec<_>>>().map_err(db_error)?;
        if rows.len() > 4096 {
            return Err(TOO_LARGE.into());
        }
        let markdown = m["format"] == "markdown";
        if m.get("format").is_some() && !markdown && m["format"] != "json" {
            return Err(INVALID.into());
        }
        let mut reply = if query {
            json!({"type":"history.result","operations":rows})
        } else if failures {
            rows.reverse();
            let events = group(
                rows,
                event,
                count(m, "min_attempts", 1)?.max(1),
                count(m, "limit", 50)?.clamp(1, 500) as usize,
            );
            json!({"type":"history.failure_events","events":events})
        } else {
            json!({"type":"history.exported","data":rows,"evidence":evidence()})
        };
        if !query {
            reply["schema_version"] = json!(1);
            reply["format"] = json!(if markdown { "markdown" } else { "json" });
            if markdown && (!failures || !event.is_empty()) {
                reply["markdown"] = json!(render(&reply, failures));
            }
        }
        if reply.to_string().len() > 3 * 1024 * 1024 {
            return Err(TOO_LARGE.into());
        }
        Ok(reply)
    }
}

type Streak = (String, String, String);

fn group(rows: Vec<Value>, filter: &str, min: u64, limit: usize) -> Vec<Value> {
    let mut events = Vec::new();
    let mut open: BTreeMap<Streak, BTreeMap<(String, String), Value>> = BTreeMap::new();
    for row in rows {
        let get = |k: &str| row[k].as_str().unwrap_or_default().to_owned();
        let key = (get("thread_id"), get("execution_id"), get("tool_name"));
        if row["success"] == true {
            if let Some(group) = open.remove(&key) {
                events.extend(group.into_values());
            }
            continue;
        }
        let outcome = (get("outcome"), get("stage"));
        let id = || {
            let raw = format!(
                "{}\0{}\0{}\0{}\0{}\0{}",
                key.0, key.1, key.2, outcome.0, outcome.1, row["id"]
            );
            hex::encode(&digest(&SHA256, raw.as_bytes()).as_ref()[..8])
        };
        let event=open.entry(key.clone()).or_default().entry(outcome.clone()).or_insert_with(||json!({
            "event_id":id(),"schema_version":1,"thread_id":key.0,"execution_id":key.1,"worker_id":null,"run_id":null,
            "tool_name":key.2,"outcome":outcome.0,"stage":outcome.1,"first_at":row["created_at"],"last_error_code":null,
            "failure_class":row["failure_class"],"attempts":[],"attribution":"correlated","final_terminal":null,
            "terminal_source":row["terminal_source"],"auto_retry":false,"evidence":evidence()
        }));
        let attempts = event["attempts"].as_array_mut().expect("constructed above");
        attempts.push(json!({"operation_id":row["id"],"tool_call_id":row["tool_call_id"],"started_at":row["created_at"],
            "duration_ms":row["duration_ms"],"outcome":outcome.0,"stage":outcome.1,"failure_class":row["failure_class"],
            "error_code":null,"error_code_known":false,"error_code_fingerprint":null,"error_fingerprint":null,"tab_id":null}));
        let n = attempts.len();
        event["attempt_count"] = json!(n);
        event["last_at"] = row["created_at"].clone();
    }
    events.extend(open.into_values().flat_map(|group| group.into_values()));
    events.retain(|e| {
        e["attempt_count"].as_u64().unwrap_or(0) >= min
            && (filter.is_empty() || e["event_id"] == filter)
    });
    events
        .sort_by_key(|e| std::cmp::Reverse(e["attempts"][0]["operation_id"].as_u64().unwrap_or(0)));
    events.truncate(limit);
    events
}

fn render(reply: &Value, failures: bool) -> String {
    use std::fmt::Write;
    let mut md = String::from(
        "# CMspark 操作诊断\n\n仅列出操作类型、时间、结果和关联编号。未包含参数、返回内容或错误原文。\n\n| 时间 | 对话 | 执行 | 工具 | 结果 | 调用编号 | 耗时 ms |\n|---|---|---|---|---|---|---|\n",
    );
    let key = if failures { "events" } else { "data" };
    for row in reply[key].as_array().into_iter().flatten() {
        let mut line = |attempt: &Value, at: &str| {
            let _ = writeln!(
                md,
                "| {} | {} | {} | {} | {} | {} | {} |",
                attempt[at],
                row["thread_id"],
                row["execution_id"],
                row["tool_name"],
                attempt["outcome"],
                attempt["tool_call_id"],
                attempt["duration_ms"]
            );
        };
        if failures {
            for a in row["attempts"].as_array().into_iter().flatten() {
                line(a, "started_at");
            }
        } else {
            line(row, "created_at");
        }
    }
    md
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::taints::TaintSet;

    #[test]
    fn task_window_progress_survives_restart_and_cannot_claim_a_later_turn() {
        let dir = crate::store::private_test_dir();
        let (thread, line) = {
            let mut db = Store::open(dir.path()).unwrap();
            let request = db
                .begin_web_with_taint("申请并核对", TaintSet::public(), true)
                .unwrap();
            let ticket = request.ticket;
            let line = db.line_for_ticket(ticket).unwrap();
            assert!(db.task_window_progress(line).is_err());
            for tool in [
                "create_tab",
                "get_interactive_snapshot",
                "type",
                "select_option",
                "get_page_text",
            ] {
                let id = db.start_operation(ticket, tool).unwrap();
                db.mark_operation_dispatched_by_id(id, tool, true).unwrap();
                db.finish_operation(ticket, tool, Outcome::Ok).unwrap();
            }
            db.start_operation(ticket, "click").unwrap();
            db.finish_operation(ticket, "click", Outcome::Denied)
                .unwrap();
            let id = db.start_operation(ticket, "click").unwrap();
            db.mark_operation_dispatched_by_id(id, "click", true)
                .unwrap();
            // Simulate losing the process after dispatch and before a receipt.
            (db.selected, line)
        };
        let mut db = Store::open(dir.path()).unwrap();
        db.select(thread).unwrap();
        let progress = db.task_window_progress(line).unwrap();
        assert_eq!(progress.actions.len(), 3);
        assert_eq!(progress.actions["type"].acknowledged, 1);
        assert_eq!(progress.actions["select_option"].acknowledged, 1);
        assert_eq!(progress.actions["click"].uncertain, 1);
        assert_eq!(progress.actions["click"].not_sent, 1);
        assert!(progress.needs_review());
        let next = db
            .begin_web_with_taint("另一项申请", TaintSet::public(), true)
            .unwrap();
        assert!(db.task_window_progress(line).is_err());
        let next_line = db.line_for_ticket(next.ticket).unwrap();
        db.start_operation(next.ticket, "click").unwrap();
        db.stop_thread(thread).unwrap();
        let next = db.task_window_progress(next_line).unwrap();
        assert!(!next.needs_review());
        assert_eq!(next.actions["click"].not_sent, 1);
        db.db
            .execute(
                "UPDATE host_messages SET created=0 WHERE line=?",
                [next_line],
            )
            .unwrap();
        assert!(db.task_window_progress(next_line).unwrap().needs_review());
        db.db.execute("DROP TABLE native_operations", []).unwrap();
        assert!(db.task_window_progress(next_line).is_err());
    }
    #[test]
    fn denials_are_separate_from_failures_and_success_breaks_a_streak() {
        let mut db = Store::memory();
        db.host_create(&json!({"id":"one"})).unwrap();
        let id = db.host_id("one", false).unwrap();
        db.host_begin(id, "sensitive-question", None, None).unwrap();
        let ticket = db.ticket_for(id).unwrap();
        for outcome in [
            Outcome::Denied,
            Outcome::Failed,
            Outcome::Failed,
            Outcome::Ok,
            Outcome::Failed,
        ] {
            db.start_operation(ticket, "list_tabs").unwrap();
            assert!(db.start_operation(ticket, "list_tabs").is_err());
            db.finish_operation(ticket, "list_tabs", outcome).unwrap();
        }
        let range = db.history_request(&json!({"type":"history.export","format":"markdown"}));
        assert!(!range.to_string().contains("sensitive-question"));
        assert_eq!(range["data"].as_array().unwrap().len(), 5);
        let query = json!({"type":"history.failure_events"});
        let events = db.history_request(&query);
        let groups = events["events"].as_array().unwrap();
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[1]["attempt_count"], 2);
        assert_eq!(groups[2]["stage"], "confirmation");
        let narrow = db.history_request(
            &json!({"type":"history.failure_events","min_attempts":2,"tool_name":"TAB","limit":1}),
        );
        assert_eq!(narrow["events"], json!([groups[1]]));
        let selected=db.history_request(&json!({"type":"history.failure_events","event_id":groups[2]["event_id"],"format":"markdown"}));
        assert_eq!(selected["events"], json!([groups[2]]));
        assert!(selected["markdown"].as_str().unwrap().contains("denied"));
        db.start_operation(ticket, "click").unwrap();
        db.stop_thread(id).unwrap();
        assert_eq!(
            db.history_request(&query)["events"][0]["outcome"],
            "cancelled"
        );
        db.host_remove("one", "hard", false).unwrap();
        assert_eq!(db.history_request(&query)["events"], json!([]));
        db.db.execute("DROP TABLE native_operations", []).unwrap();
        assert_eq!(db.history_request(&query)["unreadable"], true);
    }
}
