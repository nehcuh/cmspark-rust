//! Minimal tool journal. No arguments, model output, navigated URLs, profile
//! names, raw errors, or model-issued call IDs enter these tables.
use super::{Connection, Result, Store, Value, db_error, json, params};
use chrono::{DateTime, SecondsFormat, Utc};
use ring::digest::{SHA256, digest};
use std::collections::BTreeMap;

const DAYS: i64 = 30;
const INVALID: &str = "诊断查询范围无效";
const UNAVAILABLE: &str = "读取本机操作记录失败，请检查存储后重试。";
const TOO_LARGE: &str = "所选记录过多，请缩小时间范围后再导出。";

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
        CREATE UNIQUE INDEX IF NOT EXISTS pending_operation ON native_operations(line) WHERE outcome IS NULL;
        CREATE INDEX IF NOT EXISTS operation_time ON native_operations(started);
        CREATE TRIGGER IF NOT EXISTS stop_operation AFTER UPDATE OF state ON lines
          WHEN old.state='live' AND new.state<>'live' BEGIN
            UPDATE native_operations SET outcome='cancelled',
            duration=max(0,cast(unixepoch('subsec')*1000 AS INTEGER)-started)
            WHERE line=new.id AND outcome IS NULL;
          END;").map_err(db_error)?;
    sweep(db)
}
fn sweep(db: &Connection) -> Result<()> {
    db.execute(
        "DELETE FROM native_operations WHERE started<? AND outcome IS NOT NULL",
        [cutoff()],
    )
    .map_err(db_error)?;
    Ok(())
}
fn cutoff() -> i64 {
    Utc::now().timestamp_millis() - DAYS * 86_400_000
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Ok,
    Denied,
    Failed,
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
    // Caller passes a name from the native registry after the inference layer
    // matches it against the exact list advertised to this turn.
    pub(crate) fn start_operation(&self, ticket: u64, tool: &str) -> Result<()> {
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
        self.db
            .execute(
                "INSERT INTO native_operations(line,started,tool) VALUES(?,?,?)",
                params![line, Utc::now().timestamp_millis(), tool],
            )
            .map_err(db_error)?;
        Ok(())
    }
    pub(crate) fn finish_operation(&self, ticket: u64, tool: &str, outcome: Outcome) -> Result<()> {
        let Some(run) = self.runs.iter().find(|r| r.ticket == ticket) else {
            return Ok(());
        };
        let tag = match outcome {
            Outcome::Ok => "ok",
            Outcome::Failed => "failed",
            Outcome::Denied => "denied",
        };
        let n = self
            .db
            .execute(
                "UPDATE native_operations SET outcome=?,duration=max(0,?-started)
            WHERE line=? AND tool=? AND outcome IS NULL",
                params![tag, Utc::now().timestamp_millis(), run.row, tool],
            )
            .map_err(db_error)?;
        if n != 1 {
            return Err(UNAVAILABLE.into());
        }
        Ok(())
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
        let mut stmt=self.db.prepare("SELECT o.id,h.public_id,m.public_id,o.call,o.tool,o.started,o.duration,o.outcome,
            CASE WHEN l.id=(SELECT max(id) FROM lines WHERE thread=l.thread AND user=0) THEN 'current_execution'
            ELSE 'execution_superseded' END
            FROM native_operations o JOIN host_messages m ON o.line=m.line
            JOIN lines l ON l.id=m.line JOIN host_threads h ON m.thread=h.thread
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
