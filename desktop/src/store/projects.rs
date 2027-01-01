//! One workspace revision covers groups and membership. Foreign keys bind
//! threads by their permanent local row, including while in the recycle bin.
use super::{Connection, OptionalExtension, Store, Value, db_error, json, params};
use unicode_normalization::UnicodeNormalization;

pub(super) const MAX_PROJECTS: i64 = 256;
pub(super) const MAX_BINDINGS: i64 = 8192;
pub(super) const MAX_REVISION: i64 = 9_007_199_254_740_991;
const PROJECT_SELECT: &str = "SELECT id,name,created_at,updated_at,archived_at FROM projects";
type ProjectResult<T> = std::result::Result<T, &'static str>;
type ProjectChoice = (String, String);

#[cfg(test)]
mod quick_tests;

pub(super) fn init(db: &Connection) -> super::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_state(
            singleton INTEGER PRIMARY KEY CHECK(singleton=1),
            format_version INTEGER NOT NULL CHECK(format_version=1),
            revision INTEGER NOT NULL CHECK(revision>=0)
        );
        INSERT OR IGNORE INTO project_state(singleton,format_version,revision) VALUES(1,1,0);
        CREATE TABLE IF NOT EXISTS projects(
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            archived_at TEXT,
            creation_operation_id TEXT NOT NULL UNIQUE,
            creation_name TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS project_bindings(
            thread INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            project_id TEXT NOT NULL REFERENCES projects(id)
        );
        CREATE INDEX IF NOT EXISTS project_bindings_project ON project_bindings(project_id);",
    )
    .map_err(db_error)
}

pub(super) fn valid_uuid(value: &str) -> bool {
    if value.len() != 36
        || !value.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit() && !c.is_ascii_uppercase()
            }
        })
    {
        return false;
    }
    let Ok(id) = uuid::Uuid::parse_str(value) else {
        return false;
    };
    (1..=5).contains(&id.get_version_num()) && id.get_variant() == uuid::Variant::RFC4122
}

pub(super) fn project_name(value: Option<&Value>) -> ProjectResult<String> {
    let Some(value) = value.and_then(Value::as_str) else {
        return Err("PROJECT_INVALID");
    };
    if value
        .chars()
        .any(|c| c <= '\u{1f}' || ('\u{7f}'..='\u{9f}').contains(&c))
    {
        return Err("PROJECT_INVALID");
    }
    let name = value
        .trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
        .nfc()
        .collect::<String>();
    if name.is_empty() || name.chars().count() > 80 || name.len() > 320 {
        return Err("PROJECT_INVALID");
    }
    Ok(name)
}

fn validate(m: &Value) -> ProjectResult<String> {
    let object = m.as_object().ok_or("PROJECT_INVALID")?;
    let kind = m
        .get("type")
        .and_then(Value::as_str)
        .ok_or("PROJECT_INVALID")?;
    if !matches!(
        kind,
        "project.list"
            | "project.create"
            | "project.rename"
            | "project.archive"
            | "project.restore"
            | "thread.project.set"
    ) {
        return Err("PROJECT_INVALID");
    }
    let mut keys = vec!["type", "id"];
    if kind != "project.list" {
        keys.extend(["operation_id", "expected_revision", "user_gesture"]);
        match kind {
            "project.create" => keys.push("name"),
            "project.rename" => keys.extend(["project_id", "name"]),
            "thread.project.set" => keys.extend(["thread_id", "project_id"]),
            _ => keys.push("project_id"),
        }
    }
    if object.keys().any(|key| !keys.contains(&key.as_str())) {
        return Err("PROJECT_INVALID");
    }
    if kind == "project.list" {
        return Ok(kind.to_string());
    }
    if !m
        .get("operation_id")
        .and_then(Value::as_str)
        .is_some_and(valid_uuid)
        || m.get("user_gesture").and_then(Value::as_bool) != Some(true)
        || !m
            .get("expected_revision")
            .and_then(Value::as_i64)
            .is_some_and(|revision| (0..=MAX_REVISION).contains(&revision))
    {
        return Err("PROJECT_INVALID");
    }
    if matches!(kind, "project.create" | "project.rename") {
        project_name(m.get("name"))?;
    }
    if kind != "project.create"
        && !(kind == "thread.project.set" && m.get("project_id") == Some(&Value::Null))
        && !m
            .get("project_id")
            .and_then(Value::as_str)
            .is_some_and(valid_uuid)
    {
        return Err("PROJECT_INVALID");
    }
    if kind == "thread.project.set"
        && !m
            .get("thread_id")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.is_empty() && id.len() <= 200)
    {
        return Err("PROJECT_INVALID");
    }
    Ok(kind.to_string())
}

fn project_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": row.get::<_,String>(0)?,
        "name": row.get::<_,String>(1)?,
        "created_at": row.get::<_,String>(2)?,
        "updated_at": row.get::<_,String>(3)?,
        "archived_at": row.get::<_,Option<String>>(4)?
    }))
}

fn revision(db: &Connection) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT revision FROM project_state WHERE singleton=1",
        [],
        |row| row.get(0),
    )
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn write_error(error: rusqlite::Error) -> &'static str {
    if matches!(
        &error,
        rusqlite::Error::SqliteFailure(code, _)
            if code.code == rusqlite::ErrorCode::DatabaseBusy
    ) {
        "PROJECT_STORE_BUSY"
    } else {
        "PROJECT_WRITE_FAILED"
    }
}

fn error_copy(code: &str) -> &'static str {
    match code {
        "PROJECT_STORE_INVALID" => "项目记录不可用。对话仍可访问，请检查项目记录后重试。",
        "PROJECT_WRITE_FAILED" => "项目尚未保存，请检查存储后重试。",
        "PROJECT_STORE_BUSY" => "项目记录正在写入或需要检查遗留锁，请稍后刷新。",
        "PROJECT_CONFLICT" => "项目记录已变化，请刷新并核对后重新保存。",
        "PROJECT_NOT_FOUND" => "原项目不可用。",
        "PROJECT_ARCHIVED" => "项目已归档，恢复后才可归入。",
        "PROJECT_THREAD_NOT_FOUND" => "对话不存在或已回收。",
        "PROJECT_THREAD_BUSY" => "请先结束执行或处理待确认操作，再整理对话。",
        "PROJECT_ACTIVITY_UNKNOWN" => "执行状态暂不可核实，请稍后刷新再整理。",
        "PROJECT_LIMIT" => "项目记录已达到容量上限，尚未保存。",
        "PROJECT_METHOD_DENIED" => "该入口不支持项目整理。",
        _ => "项目请求格式无效。",
    }
}

fn check_revision(current: i64, expected: i64) -> ProjectResult<()> {
    if current != expected {
        return Err("PROJECT_CONFLICT");
    }
    if !(0..MAX_REVISION).contains(&current) {
        return Err("PROJECT_LIMIT");
    }
    Ok(())
}

fn advance_revision(db: &Connection, current: i64) -> ProjectResult<()> {
    let changed = db
        .execute(
            "UPDATE project_state SET revision=revision+1 WHERE singleton=1 AND revision=?",
            [current],
        )
        .map_err(write_error)?;
    if changed != 1 {
        return Err("PROJECT_CONFLICT");
    }
    Ok(())
}

fn set_binding(
    db: &Connection,
    row: i64,
    target: Option<&str>,
    busy: impl FnOnce() -> bool,
) -> ProjectResult<()> {
    if let Some(id) = target {
        let project = db
            .query_row(&format!("{PROJECT_SELECT} WHERE id=?"), [id], project_row)
            .optional()
            .map_err(|_| "PROJECT_STORE_INVALID")?
            .ok_or("PROJECT_NOT_FOUND")?;
        if !project["archived_at"].is_null() {
            return Err("PROJECT_ARCHIVED");
        }
    }
    // Keep the wire protocol’s target-error precedence even for a busy editor.
    if busy() {
        return Err("PROJECT_THREAD_BUSY");
    }
    if let Some(id) = target {
        let other: i64 = db
            .query_row(
                "SELECT count(*) FROM project_bindings WHERE thread<>?",
                [row],
                |row| row.get(0),
            )
            .map_err(|_| "PROJECT_STORE_INVALID")?;
        if other >= MAX_BINDINGS {
            return Err("PROJECT_LIMIT");
        }
        db.execute(
            "INSERT INTO project_bindings(thread,project_id) VALUES(?,?)
             ON CONFLICT(thread) DO UPDATE SET project_id=excluded.project_id",
            params![row, id],
        )
        .map_err(write_error)?;
    } else {
        db.execute("DELETE FROM project_bindings WHERE thread=?", [row])
            .map_err(write_error)?;
    }
    Ok(())
}

/// The thread, first message, membership and revision share the turn's transaction.
pub(super) fn bind_new(
    tx: &rusqlite::Transaction<'_>,
    row: i64,
    id: &str,
    expected: i64,
) -> super::Result<()> {
    if !valid_uuid(id) {
        return Err(error_copy("PROJECT_INVALID").into());
    }
    let current = revision(tx).map_err(|_| error_copy("PROJECT_STORE_INVALID"))?;
    check_revision(current, expected).map_err(error_copy)?;
    set_binding(tx, row, Some(id), || false).map_err(error_copy)?;
    advance_revision(tx, current).map_err(error_copy)?;
    Ok(())
}

const DRAFT_PROJECT: &str = "main-draft-project";

pub(super) fn read_main_draft_project(db: &Connection) -> super::Result<Option<ProjectChoice>> {
    db.query_row(
        "SELECT v FROM preferences WHERE k=?",
        [DRAFT_PROJECT],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .map_err(db_error)
    .map(|v| v.and_then(|v| serde_json::from_str(&v).ok()))
}

// Check the actual target at commit. An unrelated Mini project update between
// drafting and sending must not interrupt this conversation.
pub(super) fn bind_main_draft(
    tx: &rusqlite::Transaction<'_>,
    row: i64,
    project: &ProjectChoice,
) -> super::Result<()> {
    if read_main_draft_project(tx)?.as_ref() != Some(project)
        || !tx.query_row("SELECT EXISTS(SELECT 1 FROM projects WHERE id=? AND name=? AND archived_at IS NULL)",
            params![project.0, project.1], |r| r.get::<_,bool>(0)).map_err(db_error)? {
        return Err("所选项目已变化，请在输入框重新选择项目或改为项目外。草稿已保留。".into());
    }
    bind_new(tx, row, &project.0, revision(tx).map_err(db_error)?)?;
    if tx
        .execute("DELETE FROM preferences WHERE k=?", [DRAFT_PROJECT])
        .map_err(db_error)?
        != 1
    {
        return Err("未能更新项目归属，草稿已保留。".into());
    }
    Ok(())
}

impl Store {
    pub(crate) fn set_main_project(
        &mut self,
        row: i64,
        target: Option<ProjectChoice>,
        expected: i64,
    ) -> super::Result<()> {
        if self.selected != row || revision(&self.db).map_err(db_error)? != expected {
            return Err("对话或项目已变化，请重新选择。".into());
        }
        if row == 0 {
            self.set(DRAFT_PROJECT, &json!(target).to_string())?;
            self.draft_project = target;
        } else {
            if self.ticket_for(row).is_some() || self.ensure_parent_removable(row).is_err() {
                return Err("当前对话有任务进行中或只供查看。".into());
            }
            // Unlike a handoff to Mini, this never leaves the owning editor.
            // Its own unsent text and attachments are safe to keep in place.
            self.quick_project_change(json!({
                "type":"thread.project.set", "thread_id":self.public_id(row)?,
                "project_id":target.map(|v| v.0), "expected_revision":expected,
            }))?;
        }
        Ok(())
    }

    pub(crate) fn quick_projects(&self) -> super::Result<(i64, Vec<ProjectChoice>)> {
        let current = revision(&self.db).map_err(db_error)?;
        let mut stmt = self
            .db
            .prepare("SELECT id,name FROM projects WHERE archived_at IS NULL ORDER BY rowid")
            .map_err(db_error)?;
        let projects = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)?;
        Ok((current, projects))
    }

    pub(crate) fn quick_project(&self, thread: &str) -> super::Result<Option<ProjectChoice>> {
        let row = self.host_id(thread, false)?;
        self.db.query_row(
            "SELECT p.id, CASE WHEN p.archived_at IS NULL THEN p.name ELSE p.name || '（已归档）' END
             FROM project_bindings b JOIN projects p ON p.id=b.project_id WHERE b.thread=?",
            [row],
            |r| Ok((r.get(0)?, r.get(1)?))
        ).optional().map_err(db_error)
    }

    pub(crate) fn quick_create_project(
        &self,
        name: &str,
        expected: i64,
    ) -> super::Result<ProjectChoice> {
        let changed = self.quick_project_change(json!({
            "type": "project.create", "name": name, "expected_revision": expected,
        }))?;
        let id = changed["project"]["id"]
            .as_str()
            .ok_or("项目记录不可用。")?;
        let name = changed["project"]["name"]
            .as_str()
            .ok_or("项目记录不可用。")?;
        Ok((id.to_owned(), name.to_owned()))
    }

    pub(crate) fn quick_set_project(
        &self,
        thread: &str,
        id: Option<&str>,
        expected: i64,
    ) -> super::Result<()> {
        // The host checks pending approvals, editor leases and the displayed tail.
        // Recheck database-side eligibility before changing a live conversation.
        self.quick_target(thread)?.reply()?;
        self.quick_project_change(json!({
            "type": "thread.project.set", "thread_id": thread, "project_id": id, "expected_revision": expected,
        }))?;
        Ok(())
    }

    fn quick_project_change(&self, mut message: Value) -> super::Result<Value> {
        message["user_gesture"] = json!(true);
        message["operation_id"] = json!(uuid::Uuid::new_v4().to_string());
        let reply = self.project_request(&message, |_| false);
        if reply["type"] != "project.changed" {
            return Err(reply["error"].as_str().unwrap_or("项目记录不可用。").into());
        }
        Ok(reply)
    }

    pub(crate) fn project_request(&self, m: &Value, busy: impl Fn(&str) -> bool) -> Value {
        let operation = m
            .get("operation_id")
            .and_then(Value::as_str)
            .filter(|id| valid_uuid(id));
        match validate(m).and_then(|kind| {
            if kind == "project.list" {
                self.project_list()
            } else {
                let expected = m["expected_revision"].as_i64().unwrap_or(0);
                let mut reply = self.project_mutate(m, &kind, expected, busy)?;
                reply["type"] = json!("project.changed");
                reply["operation_id"] = m["operation_id"].clone();
                Ok(reply)
            }
        }) {
            Ok(reply) => reply,
            Err(code) => {
                let mut reply =
                    json!({"type":"project.error","error_code":code,"error":error_copy(code)});
                if let Some(op) = operation {
                    reply["operation_id"] = json!(op);
                }
                reply
            }
        }
    }

    fn project_list(&self) -> ProjectResult<Value> {
        let revision = revision(&self.db).map_err(|_| "PROJECT_STORE_INVALID")?;
        let mut statement = self
            .db
            .prepare(&format!("{PROJECT_SELECT} ORDER BY rowid"))
            .map_err(|_| "PROJECT_STORE_INVALID")?;
        let projects = statement
            .query_map([], project_row)
            .map_err(|_| "PROJECT_STORE_INVALID")?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|_| "PROJECT_STORE_INVALID")?;
        Ok(json!({"type":"project.state","revision":revision,"projects":projects}))
    }

    fn project_mutate(
        &self,
        m: &Value,
        kind: &str,
        expected: i64,
        busy: impl Fn(&str) -> bool,
    ) -> ProjectResult<Value> {
        let tx = self.db.unchecked_transaction().map_err(write_error)?;
        let current = revision(&tx).map_err(|_| "PROJECT_STORE_INVALID")?;
        let name = || project_name(m.get("name"));
        if kind == "project.create" {
            let prior = tx
                .query_row(
                    "SELECT id,name,created_at,updated_at,archived_at,creation_name FROM projects WHERE creation_operation_id=?",
                    [m["operation_id"].as_str().unwrap_or_default()],
                    |row| Ok((project_row(row)?, row.get::<_, String>(5)?)),
                )
                .optional()
                .map_err(|_| "PROJECT_STORE_INVALID")?;
            if let Some((project, creation_name)) = prior {
                if creation_name != name()? {
                    return Err("PROJECT_INVALID");
                }
                return Ok(json!({
                    "revision":current,"project":project,"unchanged":true
                }));
            }
        }
        check_revision(current, expected)?;
        let stamp = now();
        let mut changed = None;
        let mut result = json!({"revision":current+1});
        match kind {
            "project.create" => {
                let count: i64 = tx
                    .query_row("SELECT count(*) FROM projects", [], |row| row.get(0))
                    .map_err(|_| "PROJECT_STORE_INVALID")?;
                if count >= MAX_PROJECTS {
                    return Err("PROJECT_LIMIT");
                }
                let id = uuid::Uuid::new_v4().to_string();
                let name = name()?;
                tx.execute(
                    "INSERT INTO projects VALUES(?,?,?,?,NULL,?,?)",
                    params![id, name, stamp, stamp, m["operation_id"].as_str(), name],
                )
                .map_err(write_error)?;
                changed = Some(id);
            }
            "thread.project.set" => {
                let public = m["thread_id"].as_str().unwrap_or_default();
                let row = self
                    .host_id(public, false)
                    .map_err(|_| "PROJECT_THREAD_NOT_FOUND")?;
                if self
                    .worker_parent(row)
                    .map_err(|_| "PROJECT_STORE_INVALID")?
                    .is_some()
                {
                    return Err("PROJECT_THREAD_NOT_FOUND");
                }
                set_binding(&tx, row, m["project_id"].as_str(), || busy(public))?;
                result["thread"] = self.host_row(row).map_err(|_| "PROJECT_STORE_INVALID")?;
                result["thread_id"] = json!(public);
                result["project_id"] = m["project_id"].clone();
            }
            _ => {
                let id = m["project_id"].as_str().unwrap_or_default();
                let project = tx
                    .query_row(&format!("{PROJECT_SELECT} WHERE id=?"), [id], project_row)
                    .optional()
                    .map_err(|_| "PROJECT_STORE_INVALID")?
                    .ok_or("PROJECT_NOT_FOUND")?;
                if kind == "project.archive" {
                    let mut statement = tx
                        .prepare(
                            "SELECT h.public_id FROM project_bindings b
                             JOIN host_threads h ON h.thread=b.thread WHERE b.project_id=?",
                        )
                        .map_err(|_| "PROJECT_STORE_INVALID")?;
                    let threads = statement
                        .query_map([id], |row| row.get::<_, String>(0))
                        .map_err(|_| "PROJECT_STORE_INVALID")?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|_| "PROJECT_STORE_INVALID")?;
                    if threads.iter().any(|thread| busy(thread)) {
                        return Err("PROJECT_THREAD_BUSY");
                    }
                    if !project["archived_at"].is_null() {
                        return Ok(json!({
                            "revision":current,"project":project,"unchanged":true
                        }));
                    }
                }
                if kind == "project.restore" && project["archived_at"].is_null() {
                    return Ok(json!({
                        "revision":current,"project":project,"unchanged":true
                    }));
                }
                if kind == "project.rename" {
                    tx.execute(
                        "UPDATE projects SET name=?,updated_at=? WHERE id=?",
                        params![name()?, stamp, id],
                    )
                    .map_err(write_error)?;
                } else {
                    let archived = (kind == "project.archive").then_some(stamp.as_str());
                    tx.execute(
                        "UPDATE projects SET archived_at=?,updated_at=? WHERE id=?",
                        params![archived, stamp, id],
                    )
                    .map_err(write_error)?;
                }
                changed = Some(id.to_string());
            }
        }
        advance_revision(&tx, current)?;
        if let Some(id) = changed {
            result["project"] = tx
                .query_row(&format!("{PROJECT_SELECT} WHERE id=?"), [id], project_row)
                .map_err(|_| "PROJECT_STORE_INVALID")?;
        }
        tx.commit().map_err(write_error)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(kind: &str, operation: &str, revision: i64) -> Value {
        json!({
            "type":kind,"operation_id":operation,"expected_revision":revision,
            "user_gesture":true
        })
    }

    #[test]
    fn membership_archive_restore_and_cascade() {
        let store = Store::memory();
        let mut create = request("project.create", "123e4567-e89b-42d3-a456-426614174000", 0);
        create["name"] = json!("  项目甲  ");
        let reply = store.project_request(&create, |_| false);
        assert_eq!(reply["revision"], 1);
        assert_eq!(reply["project"]["name"], "项目甲");
        let project = reply["project"]["id"].as_str().unwrap().to_string();
        store.host_create(&json!({"id":"T"})).unwrap();
        let row = store.host_id("T", false).unwrap();
        let mut set = request(
            "thread.project.set",
            "123e4567-e89b-42d3-a456-426614174001",
            1,
        );
        set["thread_id"] = json!("T");
        set["project_id"] = json!(project);
        assert_eq!(
            store.project_request(&set, |_| true)["error_code"],
            "PROJECT_THREAD_BUSY"
        );
        assert_eq!(store.project_request(&set, |_| false)["revision"], 2);
        assert_eq!(store.host_row(row).unwrap()["project_id"], project);
        let mut archive = request("project.archive", "123e4567-e89b-42d3-a456-426614174002", 2);
        archive["project_id"] = json!(project);
        assert_eq!(
            store.project_request(&archive, |_| true)["error_code"],
            "PROJECT_THREAD_BUSY"
        );
        let archived = store.project_request(&archive, |_| false);
        assert_eq!(archived["revision"], 3);
        assert!(archived["project"]["archived_at"].is_string());
        set["operation_id"] = json!("123e4567-e89b-42d3-a456-426614174003");
        set["expected_revision"] = json!(3);
        for busy in [false, true] {
            assert_eq!(
                store.project_request(&set, |_| busy)["error_code"],
                "PROJECT_ARCHIVED"
            );
        }
        set["project_id"] = Value::Null;
        assert_eq!(
            store.project_request(&set, |_| true)["error_code"],
            "PROJECT_THREAD_BUSY"
        );
        assert_eq!(store.host_row(row).unwrap()["project_id"], project);
        store
            .db
            .execute("DELETE FROM threads WHERE id=?", [row])
            .unwrap();
        store.host_create(&json!({"id":"T"})).unwrap();
        assert!(
            store.host_row(store.host_id("T", false).unwrap()).unwrap()["project_id"].is_null()
        );
    }

    #[test]
    fn replay_conflict_and_empty_archive() {
        let store = Store::memory();
        let operation = "123e4567-e89b-42d3-a456-426614174010";
        let mut create = request("project.create", operation, 0);
        create["name"] = json!("alpha");
        let first = store.project_request(&create, |_| false);
        create["expected_revision"] = json!(999);
        let replay = store.project_request(&create, |_| false);
        assert_eq!(replay["unchanged"], true);
        assert_eq!(replay["project"]["id"], first["project"]["id"]);
        create["name"] = json!("different");
        assert_eq!(
            store.project_request(&create, |_| false)["error_code"],
            "PROJECT_INVALID"
        );
        let mut stale = request("project.archive", "123e4567-e89b-42d3-a456-426614174011", 0);
        stale["project_id"] = first["project"]["id"].clone();
        assert_eq!(
            store.project_request(&stale, |_| false)["error_code"],
            "PROJECT_CONFLICT"
        );
        stale["expected_revision"] = json!(1);
        assert_eq!(store.project_request(&stale, |_| false)["revision"], 2);
    }

    #[test]
    fn rejects_invalid_requests() {
        let store = Store::memory();
        let mut create = request("project.create", "not-a-uuid", 0);
        create["name"] = json!("ok");
        assert_eq!(
            store.project_request(&create, |_| false)["error_code"],
            "PROJECT_INVALID"
        );
        create["operation_id"] = json!("123e4567-e89b-42d3-a456-426614174020");
        create["name"] = json!("bad\nname");
        assert_eq!(
            store.project_request(&create, |_| false)["error_code"],
            "PROJECT_INVALID"
        );
        create["name"] = json!("ok");
        create["extra"] = json!(true);
        assert_eq!(
            store.project_request(&create, |_| false)["error_code"],
            "PROJECT_INVALID"
        );
    }
}
