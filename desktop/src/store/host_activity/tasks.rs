use super::{
    CONFLICT, INVALID, MISSING, QUOTA, Result, STORAGE, Store, Uuid, Value, expected, fields, json,
    params, row_id, utc_now,
};
use chrono::{DateTime, SecondsFormat, Utc};

fn time(v: &Value) -> Result<Value> {
    if v.is_null() {
        return Ok(Value::Null);
    }
    let raw = v.as_str().ok_or(INVALID)?;
    let body = raw
        .strip_suffix('Z')
        .or_else(|| {
            let i = raw.len().checked_sub(6)?;
            let suffix = raw.get(i..)?.as_bytes();
            if !matches!(suffix[0], b'+' | b'-') || suffix[3] != b':' {
                return None;
            }
            raw.get(..i)
        })
        .ok_or(INVALID)?;
    if (body.len() != 19 && !(21..=23).contains(&body.len()))
        || body.as_bytes().get(10) != Some(&b'T')
        || body.len() > 19 && body.as_bytes().get(19) != Some(&b'.')
    {
        return Err(INVALID);
    }
    let value = DateTime::parse_from_rfc3339(raw).map_err(|_| INVALID)?;
    // Keep UTC dates fixed-width so SQLite's order agrees with UTC time.
    if value.timestamp_subsec_nanos() >= 1_000_000_000
        || !(0..=9999).contains(&chrono::Datelike::year(&value.with_timezone(&Utc)))
    {
        return Err(INVALID);
    }
    Ok(json!(
        value
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Millis, true)
    ))
}

fn validate_text(v: &Value, key: &str) -> Result<Value> {
    let item = v.as_str().ok_or(INVALID)?;
    let max = if key == "title" { 300 } else { 200 };
    if item.encode_utf16().count() > max
        || item.contains(char::is_control)
        || matches!(key, "title" | "owner") && item.trim().is_empty()
    {
        return Err(INVALID);
    }
    Ok(json!(item.trim()))
}

fn apply(todo: &mut Value, patch: &Value, new: bool) -> Result<()> {
    let data = patch.as_object().filter(|o| !o.is_empty()).ok_or(INVALID)?;
    if new && (!data.contains_key("title") || !data.contains_key("owner")) {
        return Err(INVALID);
    }
    for (key, v) in data {
        todo[key] = match key.as_str() {
            "title" | "owner" | "tracker" | "feedback_to" => validate_text(v, key)?,
            "due_at" => time(v)?,
            "remind_at" => {
                let value = time(v)?;
                if todo[key] != value {
                    todo["reminder"] =
                        json!({"status":if value.is_null(){"none"}else{"scheduled"}});
                }
                value
            }
            "kind" if matches!(v.as_str(), Some("own" | "supervise")) => v.clone(),
            "feedback_required" if v.is_boolean() => v.clone(),
            "handling_status" if !new && matches!(v.as_str(), Some("open" | "done")) => v.clone(),
            "feedback_status"
                if !new && matches!(v.as_str(), Some("pending" | "done" | "not_required")) =>
            {
                v.clone()
            }
            _ => return Err(INVALID),
        };
    }
    if todo["feedback_required"] == false {
        todo["feedback_status"] = json!("not_required");
    } else if todo["feedback_status"] == "not_required" {
        if patch["feedback_required"] != true {
            return Err(INVALID);
        }
        todo["feedback_status"] = json!("pending");
    }
    Ok(())
}

impl Store {
    pub(super) fn change_todo(&self, kind: &str, m: &Value) -> Result<String> {
        let revision = expected(m)?;
        let now = utc_now();
        if kind == "todo.create" {
            fields(m, &["id", "type", "source_id", "expected_revision", "task"])?;
            let source = row_id(&m["source_id"])?;
            self.ensure_activity_revision(revision)?;
            let count: usize =
                self.db
                    .query_row("SELECT count(*) FROM panel_personal_todos", [], |r| {
                        r.get(0)
                    })?;
            if count >= 3000 {
                return Err(QUOTA);
            }
            let quote = self.activity_quote(source)?;
            let id = Uuid::new_v4().to_string();
            let mut todo = json!({
                "id":id,"revision":0,"created_at":now,"updated_at":now,"tracker":"","feedback_to":"",
                "due_at":null,"remind_at":null,"feedback_required":false,"kind":"own",
                "handling_status":"open","feedback_status":"not_required","reminder":{"status":"none"},
                "evidence":{"source_id":source,"app_id":"manual.screenshot","group":"","sender":"","message_time":"","quote":quote}
            });
            apply(&mut todo, &m["task"], true)?;
            if self.db.execute(
                "INSERT INTO panel_personal_todos(id,data) VALUES(?,?)",
                params![id, todo.to_string()],
            )? != 1
            {
                return Err(STORAGE);
            }
            Ok(id)
        } else {
            fields(m, &["id", "type", "todo_id", "expected_revision", "patch"])?;
            let id = row_id(&m["todo_id"])?;
            let raw: String = self
                .db
                .query_row(
                    "SELECT data FROM panel_personal_todos WHERE id=?",
                    [id],
                    |r| r.get(0),
                )
                .map_err(|_| MISSING)?;
            let mut todo: Value = serde_json::from_str(&raw).map_err(|_| STORAGE)?;
            if todo["revision"] != revision {
                return Err(CONFLICT);
            }
            apply(&mut todo, &m["patch"], false)?;
            todo["revision"] = json!(revision + 1);
            todo["updated_at"] = json!(now);
            if self.db.execute(
                "UPDATE panel_personal_todos SET data=? WHERE id=?",
                params![todo.to_string(), id],
            )? != 1
            {
                return Err(STORAGE);
            }
            Ok(id.to_owned())
        }
    }
}

// Personal tasks stay separate from executable background jobs. The desktop
// reads only the displayed fields, never the full archive or screenshots.
#[derive(Clone)]
pub(crate) struct PersonalTask {
    pub id: String,
    pub revision: u64,
    pub title: String,
    pub owner: String,
    pub deadline: Option<String>,
    pub feedback_pending: bool,
}

impl Store {
    pub(crate) fn task_slice(
        &self,
        done: bool,
        offset: usize,
        limit: usize,
    ) -> crate::Result<(usize, Vec<PersonalTask>)> {
        let read = || -> Result<_> {
            let status = if done { "done" } else { "open" };
            let tx = self.db.unchecked_transaction()?;
            let count=tx.query_row("SELECT count(*) FROM panel_personal_todos WHERE json_extract(data,'$.handling_status')=?",[status],|r|r.get(0))?;
            let mut query=tx.prepare("SELECT id,json_extract(data,'$.revision'),json_extract(data,'$.title'),
              json_extract(data,'$.owner'),json_extract(data,'$.due_at'),json_extract(data,'$.feedback_status')='pending'
              FROM panel_personal_todos WHERE json_extract(data,'$.handling_status')=?
              ORDER BY rowid DESC LIMIT ? OFFSET ?")?;
            let rows = query
                .query_map(params![status, limit.min(25), offset], |r| {
                    Ok(PersonalTask {
                        id: r.get(0)?,
                        revision: r.get(1)?,
                        title: r.get(2)?,
                        owner: r.get(3)?,
                        deadline: r.get(4)?,
                        feedback_pending: r.get(5)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(query);
            tx.commit()?;
            Ok((count, rows))
        };
        read().map_err(|e| e.1.to_owned())
    }
}
