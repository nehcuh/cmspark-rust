//! Personal workspace. These records are independent of executable plans.
//! This service accepts explicitly imported screenshots only. It has no
//! capture authority, no model credential and no network-enabled extractor.
use super::{Connection, OptionalExtension, Store, Value, db_error, json, params};
use chrono::{SecondsFormat, Utc};
use uuid::Uuid;

pub(crate) mod extract;
mod image;
pub(crate) use image::{MiniTodo, checked_png};
#[cfg(target_os = "macos")]
pub(crate) use image::{preview_ocr, read_png, scope};
mod reminders;
mod tasks;
pub(crate) use tasks::PersonalTask;

pub(crate) use reminders::Delivery;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Error(&'static str, &'static str);
type Result<T> = std::result::Result<T, Error>;
const INVALID: Error = Error("INVALID_REQUEST", "请求无效，请核对输入后重试。");
const STORAGE: Error = Error("ACTIVITY_FAILED", "本机活动存储不可用，请刷新后重试。");
const UNAVAILABLE: Error = Error(
    "UNSUPPORTED_PLATFORM",
    "当前仅支持手动导入 PNG 和录入待办。未开启屏幕采集或模型分析。",
);
const CONFLICT: Error = Error(
    "REVISION_CONFLICT",
    "活动或事项已在别处更改，请刷新后核对。",
);
const MISSING: Error = Error("NOT_FOUND", "来源或事项不存在。");
const QUOTA: Error = Error("QUOTA_EXCEEDED", "活动存储已达上限，请清理来源后重试。");
const CLOSED: Error = Error("SESSION_CLOSED", "原连接已关闭，本次操作已取消。");

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        STORAGE
    }
}

pub(super) fn init(db: &Connection) -> super::Result<()> {
    db.execute_batch(
        "BEGIN IMMEDIATE;
        CREATE TABLE IF NOT EXISTS panel_activity(
            singleton INTEGER PRIMARY KEY CHECK(singleton=1), revision INTEGER NOT NULL CHECK(revision BETWEEN 0 AND 9007199254740991),
            interval_ms INTEGER NOT NULL, language TEXT NOT NULL, days INTEGER NOT NULL, mb INTEGER NOT NULL
        );
        INSERT OR IGNORE INTO panel_activity VALUES(1,0,30000,'zh-Hans',14,512);
        CREATE TABLE IF NOT EXISTS panel_activity_images(
            id TEXT PRIMARY KEY, captured TEXT NOT NULL, hash TEXT UNIQUE NOT NULL,
            image BLOB NOT NULL, transcript TEXT NOT NULL, recognition TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS panel_activity_window_source(
            source TEXT PRIMARY KEY REFERENCES panel_activity_images(id) ON DELETE CASCADE, details TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS panel_todo_drafts(
            id TEXT PRIMARY KEY,source TEXT NOT NULL REFERENCES panel_activity_images(id) ON DELETE CASCADE,
            fingerprint TEXT NOT NULL,data TEXT NOT NULL,UNIQUE(source,fingerprint)
        );
        CREATE INDEX IF NOT EXISTS panel_expiry ON panel_activity_images(captured);
        CREATE TABLE IF NOT EXISTS panel_personal_todos(id TEXT PRIMARY KEY, data TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS panel_due ON panel_personal_todos(json_extract(data,'$.remind_at'))
           WHERE json_extract(data,'$.reminder.status')='scheduled';
        UPDATE panel_personal_todos SET data=json_set(data,'$.reminder.status','unknown',
            '$.revision',json_extract(data,'$.revision')+1)
            WHERE json_extract(data,'$.reminder.status')='attempting';
        UPDATE panel_activity SET revision=revision+1 WHERE changes()>0;
        COMMIT;"
    ).map_err(db_error)
}

fn utc_now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn fields(value: &Value, keys: &[&str]) -> Result<()> {
    let obj = value.as_object().ok_or(INVALID)?;
    if obj.keys().any(|k| !keys.contains(&k.as_str())) {
        return Err(INVALID);
    }
    Ok(())
}

fn row_id(v: &Value) -> Result<&str> {
    let raw = v.as_str().ok_or(INVALID)?;
    let id = Uuid::parse_str(raw).map_err(|_| INVALID)?;
    if raw != id.to_string() {
        return Err(INVALID);
    }
    Ok(raw)
}

fn expected(m: &Value) -> Result<u64> {
    m["expected_revision"]
        .as_u64()
        .filter(|r| *r <= 9007199254740991)
        .ok_or(INVALID)
}

fn request_id(m: &Value) -> Result<&str> {
    m["id"]
        .as_str()
        .filter(|s| {
            (1..=128).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-:".contains(&b))
        })
        .ok_or(INVALID)
}

pub(crate) fn preview_id(m: &Value) -> Option<&str> {
    request_id(m).ok()
}
pub(crate) fn picker_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::meeting::snapshot::supported()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

fn failure(id: &str, error: Error) -> Value {
    json!({"type":"activity.result","id":id,"ok":false,"error_code":error.0,"error":error.1})
}

pub(crate) fn busy(m: &Value) -> Value {
    failure(
        request_id(m).unwrap_or(""),
        Error("BUSY", "上一张截图仍在处理中，请稍后重试。"),
    )
}

impl Store {
    pub(crate) fn window_settings(&self) -> Option<(u64, u64, String)> {
        self.db.query_row("SELECT revision,interval_ms,language FROM panel_activity WHERE interval_ms BETWEEN 3000 AND 600000 AND language IN ('zh-Hans','zh-Hant','en-US')",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).ok()
    }
    pub(crate) fn host_activity(&self, m: &Value, current: impl Fn() -> bool) -> Value {
        let id = request_id(m).unwrap_or("");
        self.personal_request(m, &current)
            .unwrap_or_else(|error| failure(id, error))
    }

    fn personal_request(&self, m: &Value, current: &impl Fn() -> bool) -> Result<Value> {
        let id = request_id(m)?;
        if !current() {
            return Err(CLOSED);
        }
        let kind = m["type"].as_str().ok_or(INVALID)?;
        let tx = self.db.unchecked_transaction()?;
        // Timer-based cleanup also runs while the panel is closed. An expired
        // source must never be exposed even before the first timer tick.
        self.expire_sources()?;
        let mut result = json!({"type":"activity.result","id":id,"ok":true});
        match kind {
            "activity.state" => fields(m, &["id", "type"])?,
            "activity.apps" => {
                fields(m, &["id", "type"])?;
                result["apps"] = json!([]);
            }
            "activity.configure" => {
                fields(
                    m,
                    &[
                        "id",
                        "type",
                        "patch",
                        "expected_revision",
                        "expected_model_target",
                    ],
                )?;
                if m.get("expected_model_target").is_some_and(|v| v != "ocr") {
                    return Err(UNAVAILABLE);
                }
                self.ensure_activity_revision(expected(m)?)?;
                self.configure_activity(&m["patch"])?;
                self.prune_sources()?;
                self.bump_activity()?;
            }
            "activity.source" => {
                fields(m, &["id", "type", "source_id"])?;
                result["source"] = self.activity_source(row_id(&m["source_id"])?)?;
            }
            "activity.delete" => {
                fields(m, &["id", "type", "source_id"])?;
                let source = m.get("source_id").map(row_id).transpose()?;
                let removed = tx.execute(
                    "DELETE FROM panel_activity_images WHERE ?1 IS NULL OR id=?1",
                    [source],
                )?;
                if source.is_some() && removed == 0 {
                    return Err(MISSING);
                }
                self.clear_evidence()?;
                // Invalidate an in-flight import even if no old images remain.
                self.bump_activity()?;
            }
            "todo.create" | "todo.update" => {
                self.change_todo(kind, m)?;
                self.bump_activity()?;
            }
            "todo.confirm" | "todo.dismiss" => {
                self.review_candidate(kind, m)?;
                self.bump_activity()?;
            }
            _ => return Err(UNAVAILABLE),
        }
        if result.get("source").is_none() && result.get("apps").is_none() {
            result["state"] = self.activity_state()?;
        }
        if !current() {
            return Err(CLOSED);
        }
        tx.commit()?;
        Ok(result)
    }

    fn bump_activity(&self) -> Result<()> {
        if self
            .db
            .execute("UPDATE panel_activity SET revision=revision+1", [])?
            != 1
        {
            return Err(STORAGE);
        }
        Ok(())
    }

    fn ensure_activity_revision(&self, revision: u64) -> Result<()> {
        let current: u64 = self
            .db
            .query_row("SELECT revision FROM panel_activity", [], |r| r.get(0))?;
        if current != revision {
            return Err(CONFLICT);
        }
        Ok(())
    }

    fn configure_activity(&self, patch: &Value) -> Result<()> {
        if patch.as_object().is_none_or(|o| o.is_empty()) {
            return Err(INVALID);
        }
        for (key, value) in patch.as_object().ok_or(INVALID)? {
            let (column, min, max) = match key.as_str() {
                "ocr_language"
                    if matches!(value.as_str(), Some("zh-Hans" | "zh-Hant" | "en-US")) =>
                {
                    self.db
                        .execute("UPDATE panel_activity SET language=?", [value.as_str()])?;
                    continue;
                }
                "enabled" | "image_ai_enabled" | "title_ai_enabled" | "ocr_ai_enabled"
                    if value == false =>
                {
                    continue;
                }
                "allowed_apps" if value == &json!([]) => continue,
                "extraction_mode" if value == "ocr" => continue,
                "interval_ms" => ("interval_ms", 3000, 600000),
                "retention_days" => ("days", 1, 90),
                "max_storage_mb" => ("mb", 16, 10240),
                _ => return Err(UNAVAILABLE),
            };
            let n = value
                .as_i64()
                .filter(|n| (min..=max).contains(n))
                .ok_or(INVALID)?;
            self.db
                .execute(&format!("UPDATE panel_activity SET {column}=?"), [n])?;
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn activity_language(&self) -> Option<String> {
        self.db
            .query_row("SELECT language FROM panel_activity", [], |r| r.get(0))
            .ok()
    }
    fn activity_state(&self) -> Result<Value> {
        let (revision, interval, language, days, mb): (u64, u64, String, u64, u64) =
            self.db.query_row(
                "SELECT revision,interval_ms,language,days,mb FROM panel_activity",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?;
        let mut query = self
            .db
            .prepare("SELECT data FROM panel_personal_todos ORDER BY rowid DESC")?;
        let todos = query
            .query_map([], |r| r.get::<_, String>(0))?
            .map(|v| serde_json::from_str::<Value>(&v?).map_err(|_| STORAGE))
            .collect::<Result<Vec<_>>>()?;
        let platform = match std::env::consts::OS {
            "macos" => "darwin",
            "windows" => "win32",
            other => other,
        };
        let sources = self.activity_sources()?;
        let state = json!({
            "version":1,"revision":revision,"config":{
                "enabled":false,"allowed_apps":[],"interval_ms":interval,"ocr_ai_enabled":false,
                "retention_days":days,"max_storage_mb":mb,"ocr_language":language,"extraction_mode":"ocr",
                "image_ai_enabled":false,"title_ai_enabled":false
            },
            "sources":sources,"candidates":self.activity_candidates()?,"todos":todos,
            "runtime":{"platform":platform,"native_window_picker":picker_available(),"capture_mode":"manual-only","supported":false,
                "running":false,"scanning":false,"fixed_window_supported":false,"chat_scope_supported":false,
                "last_scan_at":null,"last_success_at":null,"status":"manual","error":null,
                "model_unavailable":"独立版未启用自动提取，请打开来源后手动录入待办。",
                "coverage":"只保留你主动导入的截图和识别结果，不读取其他窗口，不发送给模型。提醒需要独立版运行并允许系统通知。"}
        });
        let encoded = state.to_string().len();
        let transcripts: usize = self.db.query_row(
            "SELECT COALESCE(sum(octet_length(transcript)),0) FROM panel_activity_images",
            [],
            |r| r.get(0),
        )?;
        if encoded > 8 * 1024 * 1024 || transcripts.saturating_add(encoded) > 16 * 1024 * 1024 {
            return Err(QUOTA);
        }
        Ok(state)
    }
}
