//! Immutable, chat-scoped review requests. No checkout, shell,
//! network or implicit evidence. A receipt records a human import, never a pass.
use super::*;
use uuid::Uuid;
pub(crate) mod catalog;
pub(crate) mod comparison;
mod context;
mod contract;
mod diff;
mod draft;
mod evidence;
mod material;
#[cfg(test)]
mod tests;
use contract::{identity, review_id};

const INVALID: &str = "评审范围或报告格式不正确。请核对仓库、提交和未验证的审阅范围。";
const UNAVAILABLE: &str = "评审任务已失效，或当前对话不允许导入。";
const CONFLICT: &str = "该编号已登记不同内容。请新建评审任务。";

fn notice(id: &str, rid: &str) -> String {
    format!(
        "已确认导入外部评审报告。评审编号 {id}，回执 {rid}。仓库、差异和测试未经核验。可在原对话单独批准 code_review_read 核对。"
    )
}

// A handback is an out-of-band notification. Keep it in the UI journal but
// exclude it from model history only at a turn boundary with its own receipt.
pub(in crate::store) fn dialogue<'a>(
    db: &Connection,
    thread: i64,
    lines: &'a [Line],
) -> Result<Vec<&'a Line>> {
    // Keep the full transcript in the UI. Old deliveries must not become
    // implicit inputs to a new task, even in a preview or regeneration.
    let floor = crate::store::fleet::line_floor(db, thread)?;
    let mut turns = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        if line.id <= floor {
            continue;
        }
        if turns.len().is_multiple_of(2) && is_notice(db, thread, index, line)? {
            continue;
        }
        turns.push(line);
    }
    Ok(turns)
}

fn is_notice(db: &Connection, thread: i64, index: usize, line: &Line) -> Result<bool> {
    if line.user || !line.state.is_empty() || !line.body.starts_with("已确认导入外部评审报告。")
    {
        return Ok(false);
    }
    let found: Option<(String, String)> = db.query_row(
                "SELECT e.review, json_extract(e.receipt,'$.id') FROM host_messages m
                 JOIN external_reviews e ON e.thread=m.thread
                 WHERE m.thread=?1 AND m.line=(SELECT id FROM lines WHERE thread=?1 ORDER BY id LIMIT 1 OFFSET ?2)
                 AND m.public_id='code-review-'||json_extract(e.receipt,'$.id')
                 AND json_extract(e.receipt,'$.origin')='user_confirmed_external_assessment'",
                params![thread, index],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ).optional().map_err(db_error)?;
    Ok(found.is_some_and(|(id, rid)| {
        Uuid::parse_str(&id).is_ok()
            && Uuid::parse_str(&rid).is_ok()
            && line.body == notice(&id, &rid)
    }))
}

// Forked lines receive fresh IDs. Do not copy a receipt or its notification
// into an unrelated thread, and never treat the notification as an answer.
pub(super) fn fork_exclusions(db: &Connection, thread: i64, last: i64) -> Result<String> {
    // A fork is based on the selected task, including when its last message
    // is an old delivery. Never move a preceding task into the new prompt.
    let floor: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(through_line),0) FROM native_fleet_history
         WHERE owner=? AND through_line<?",
            params![thread, last],
            |r| r.get(0),
        )
        .map_err(db_error)?;
    let mut stmt = db
        .prepare("SELECT id,user,body,state FROM lines WHERE thread=? AND id<=? ORDER BY id")
        .map_err(db_error)?;
    let mut rows = stmt.query(params![thread, last]).map_err(db_error)?;
    let mut skipped = Vec::new();
    let mut index = 0usize;
    while let Some(row) = rows.next().map_err(db_error)? {
        let id: i64 = row.get(0).map_err(db_error)?;
        if id <= floor {
            skipped.push(id);
            index += 1;
            continue;
        }
        let user: bool = row.get(1).map_err(db_error)?;
        if user != (index - skipped.len()).is_multiple_of(2) {
            let line = Line {
                id,
                user,
                desktop_web: false,
                task_window: false,
                desktop_app: false,
                public_query: false,
                body: row.get(2).map_err(db_error)?,
                state: row.get(3).map_err(db_error)?,
                taints: crate::store::taints::TaintSet::public(),
            };
            if id == last || !is_notice(db, thread, index, &line)? {
                return Err("invalid_fork_point".into());
            }
            skipped.push(id);
        }
        index += 1;
    }
    Ok(json!(skipped).to_string())
}

pub(in crate::store) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS external_reviews(
        review TEXT PRIMARY KEY, thread INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        request TEXT NOT NULL, identity TEXT NOT NULL, created TEXT NOT NULL,
        receipt TEXT, UNIQUE(thread,request));
        CREATE TABLE IF NOT EXISTS review_assessments(
          review TEXT PRIMARY KEY REFERENCES external_reviews(review) ON DELETE CASCADE, assessment TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS browser_unchanged(
          observation TEXT PRIMARY KEY REFERENCES browser_observations(observation) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS browser_comparisons(
          observation TEXT PRIMARY KEY REFERENCES browser_unchanged(observation) ON DELETE CASCADE,
          comparison TEXT NOT NULL,digest TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS evidence_drafts(
          id TEXT PRIMARY KEY, thread INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
          revision INTEGER NOT NULL, draft TEXT NOT NULL, digest TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS evidence_thread ON evidence_drafts(thread);
        CREATE TABLE IF NOT EXISTS evidence_commands(
          thread INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE, request TEXT NOT NULL, digest TEXT NOT NULL,
          reply TEXT NOT NULL, PRIMARY KEY(thread,request));
        CREATE TABLE IF NOT EXISTS evidence_artifact_taints(
          thread INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
          kind TEXT NOT NULL,
          artifact_id TEXT NOT NULL,
          mask INTEGER NOT NULL,
          PRIMARY KEY(thread, kind, artifact_id));",
    )
    .map_err(db_error)
}

fn digest(v: &Value) -> String {
    hex::encode(ring::digest::digest(
        &ring::digest::SHA256,
        v.to_string().as_bytes(),
    ))
}

pub(super) fn value_references_browser_observation(v: &Value) -> bool {
    match v {
        Value::Object(map) => map.iter().any(|(k, val)| {
            ((k == "observation_id" || k == "comparison_observation_id") && !val.is_null())
                || value_references_browser_observation(val)
        }),
        Value::Array(items) => items.iter().any(value_references_browser_observation),
        _ => false,
    }
}

pub(crate) struct Scope {
    row: i64,
    id: String,
    identity: Value,
    created: String,
    receipt: Option<Value>,
    assessment: Option<Value>,
    snapshot: context::Snapshot,
}
impl Scope {
    fn view(&self, include_report: bool) -> Value {
        let gaps = self.gaps();
        let comparison = self.snapshot.comparison_digest.is_some();
        let files = if comparison && !include_report {
            &[][..]
        } else {
            self.snapshot.files.as_slice()
        };
        json!({"review_id":self.id,"created_at":self.created,"repository":self.identity["repository"],
            "base":self.identity["base"],"head":self.identity["head"],"diff_hash":self.snapshot.hash,"files":files,"sources":self.snapshot.sources,
            "business_context":self.identity.get("business_context").cloned().unwrap_or_else(||json!([])),
            "identity_state":if comparison{"host_comparison_verified"}else if self.snapshot.metadata{"page_text_present"}else{"requested_only"},
            "coverage":if comparison{"complete"}else if self.snapshot.partial{"partial"}else{"unknown"},
            "adapter":if comparison{"github_compare_two_dot.v1"}else{"unified_diff_text.v1"},
            "comparison_digest":self.snapshot.comparison_digest,
            "comparison_semantics":comparison.then_some("two_dot_trees"),"review_ready":false,"untrusted":true,
            "assessment":if include_report {self.assessment.as_ref()} else {None},
            "material_bindings":self.materials().collect::<Vec<_>>(),
            "gaps":gaps,"has_receipt":self.receipt.is_some(),"receipt":if include_report {self.receipt.as_ref()} else {None}})
    }
    pub(crate) fn template(&self) -> String {
        let example = json!({"review_id":self.id,"repository":self.identity["repository"],"base":self.identity["base"],
            "head":self.identity["head"],"diff_hash":self.snapshot.hash,"status":"partial","summary":"填写实际评审结论和未核实事项",
            "reviewed_files":[],"findings":[],"mappings":[]});
        format!(
            "请仅复核以下范围，不修改文件。仓库、提交身份、文件差异与测试均未经本应用验证。无法核实请保留 partial。请按下列 JSON 结构填写，路径仅使用仓库相对路径。findings 中每项包含 severity、summary、path、side 和 line。请保留原始 diff_hash。仅可引用原对话已登记的业务关联，未知时保留 mappings=[]。\n{}",
            serde_json::to_string_pretty(&example).expect("JSON")
        )
    }
    pub(crate) fn validate(&self, report: &Value) -> Result<()> {
        self.check_report(report)?;
        if self
            .receipt
            .as_ref()
            .is_some_and(|r| r["report"] != *report)
        {
            return Err(CONFLICT.into());
        }
        Ok(())
    }
}

impl Store {
    pub(crate) fn record_evidence_artifact_taints(
        &self,
        thread_row: i64,
        kind: &str,
        artifact_id: &str,
        extra: &taints::TaintSet,
    ) -> Result<()> {
        let mut combined = self.producing_turn_taints(thread_row)?;
        combined.insert(taints::TaintClass::PrivateLocal);
        combined.union_with(extra);
        let existing: Option<i64> = self
            .db
            .query_row(
                "SELECT mask FROM evidence_artifact_taints WHERE thread=?1 AND kind=?2 AND artifact_id=?3",
                params![thread_row, kind, artifact_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(mask) = existing {
            combined.union_with(&taints::TaintSet::from_db(Some(mask)));
        }
        self.db
            .execute(
                "INSERT INTO evidence_artifact_taints(thread, kind, artifact_id, mask)
                 VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(thread, kind, artifact_id) DO UPDATE SET mask = mask | excluded.mask",
                params![thread_row, kind, artifact_id, combined.to_mask()],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub(crate) fn evidence_artifact_taints(
        &self,
        thread_row: i64,
        kind: &str,
        artifact_id: &str,
    ) -> Result<taints::TaintSet> {
        let stored: Option<i64> = self
            .db
            .query_row(
                "SELECT mask FROM evidence_artifact_taints WHERE thread=?1 AND kind=?2 AND artifact_id=?3",
                params![thread_row, kind, artifact_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(mask) = stored {
            return Ok(taints::TaintSet::from_db(Some(mask)));
        }
        let exists: bool = match kind {
            "draft" => self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM evidence_drafts WHERE thread=?1 AND id=?2)",
                    params![thread_row, artifact_id],
                    |r| r.get(0),
                )
                .map_err(db_error)?,
            "review" => self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM external_reviews WHERE thread=?1 AND review=?2)",
                    params![thread_row, artifact_id],
                    |r| r.get(0),
                )
                .map_err(db_error)?,
            _ => false,
        };
        if exists {
            // Fail closed for legacy artifacts created before `evidence_artifact_taints` (`R23-P0-02`).
            return Ok(taints::TaintSet::from_db(None));
        }
        Ok(taints::TaintSet::public())
    }

    pub(crate) fn evidence_operation_taints(
        &self,
        thread_row: i64,
        op: catalog::Operation,
        args: &Value,
    ) -> Result<taints::TaintSet> {
        let mut combined = taints::TaintSet::singleton(taints::TaintClass::PrivateLocal);
        if value_references_browser_observation(args) {
            combined.insert(taints::TaintClass::LoggedInChrome);
        }
        match op {
            catalog::Operation::NewDraft => {}
            catalog::Operation::UpdateDraft
            | catalog::Operation::ReadDraft
            | catalog::Operation::RenderDraft => {
                if let Some(draft_id) = args["draft_id"].as_str() {
                    combined
                        .union_with(&self.evidence_artifact_taints(thread_row, "draft", draft_id)?);
                }
            }
            catalog::Operation::Create => {
                if let Some(materials) = args["materials"].as_array() {
                    for binding in materials {
                        if let Some(draft_id) = binding["draft_id"].as_str() {
                            combined.union_with(
                                &self.evidence_artifact_taints(thread_row, "draft", draft_id)?,
                            );
                        }
                    }
                }
            }
            catalog::Operation::Read | catalog::Operation::Assess => {
                if let Some(review_id) = args["review_id"].as_str() {
                    combined.union_with(
                        &self.evidence_artifact_taints(thread_row, "review", review_id)?,
                    );
                }
            }
            catalog::Operation::Render => {
                if let Some(review_id) = args["review_id"].as_str() {
                    combined.union_with(
                        &self.evidence_artifact_taints(thread_row, "review", review_id)?,
                    );
                }
                if let Some(draft_id) = args["draft_id"].as_str() {
                    combined
                        .union_with(&self.evidence_artifact_taints(thread_row, "draft", draft_id)?);
                }
            }
        }
        Ok(combined)
    }

    fn review_thread(&self, thread: &str) -> Result<i64> {
        let row = self.host_id(thread, false)?;
        let metadata = self.host_row(row)?;
        if metadata["execution_policy"] == "plan_readonly"
            || !metadata["agent_role"].is_null()
            || !metadata["meeting_id"].is_null()
            || metadata["mission_pack_id"] == "meeting-minutes"
        {
            return Err(UNAVAILABLE.into());
        }
        Ok(row)
    }

    pub(crate) fn create_review(&self, thread: &str, args: &Value) -> Result<Value> {
        let input = identity(args)?;
        let tx = self.savepoint("create_review")?;
        let row = self.review_thread(thread)?;
        let key = input["request_id"].as_str().ok_or(INVALID)?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT review FROM external_reviews WHERE thread=? AND request=?",
                params![row, key],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        let id = if let Some(id) = existing {
            id
        } else {
            let id = Uuid::new_v4().to_string();
            let n=tx.execute("INSERT INTO external_reviews(review,thread,request,identity,created)
                SELECT ?1,?2,?3,?4,?5 WHERE (SELECT count(*) FROM external_reviews WHERE thread=?2)<16",
                params![id,row,key,input.to_string(),chrono::Utc::now().to_rfc3339()]).map_err(db_error)?;
            if n != 1 {
                return Err("此对话中的外部评审已达 16 项上限。".into());
            }
            id
        };
        let scope = self.review_scope(thread, &id)?;
        if scope.identity != input {
            return Err(CONFLICT.into());
        }
        scope.check_materials(self)?;
        material::budget(self, row)?;
        let mut extra = taints::TaintSet::public();
        if value_references_browser_observation(&scope.identity) {
            extra.insert(taints::TaintClass::LoggedInChrome);
        }
        for binding in scope.materials() {
            if let Some(draft_id) = binding["draft_id"].as_str() {
                extra.union_with(&self.evidence_artifact_taints(row, "draft", draft_id)?);
            }
        }
        self.record_evidence_artifact_taints(row, "review", &id, &extra)?;
        let view = scope.view(false);
        tx.commit()?;
        Ok(view)
    }
    pub(crate) fn read_review(&self, thread: &str, args: &Value) -> Result<Value> {
        Ok(self.review_scope(thread, review_id(args)?)?.view(true))
    }
    pub(crate) fn review_scope(&self, thread: &str, id: &str) -> Result<Scope> {
        let row = self.review_thread(thread)?;
        let (request,raw,created,received):(String,String,String,Option<String>)=self.db.query_row(
            "SELECT request,identity,created,receipt FROM external_reviews WHERE thread=? AND review=?",
            params![row,id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(db_error)?.ok_or(UNAVAILABLE)?;
        let input: Value = serde_json::from_str(&raw).map_err(|_| INVALID)?;
        if identity(&input)? != input || input["request_id"] != request {
            return Err(INVALID.into());
        }
        let mut scope = Scope {
            row,
            id: id.into(),
            snapshot: context::Snapshot::new(self, row, &input)?,
            identity: input,
            created,
            receipt: None,
            assessment: None,
        };
        if let Some(raw) = received {
            let receipt: Value = serde_json::from_str(&raw).map_err(|_| INVALID)?;
            scope.validate(&receipt["report"])?;
            if receipt["origin"] != "user_confirmed_external_assessment"
                || receipt["digest"] != digest(&receipt["report"])
                || receipt.as_object().is_none_or(|o| o.len() != 5)
                || receipt["id"]
                    .as_str()
                    .and_then(|v| Uuid::parse_str(v).ok())
                    .is_none()
                || receipt["received_at"]
                    .as_str()
                    .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
                    .is_none()
            {
                return Err(INVALID.into());
            }
            scope.receipt = Some(receipt);
        }
        scope.assessment(self)?;
        Ok(scope)
    }

    // Receipt + notification are a single SQLite transaction. Retry returns
    // the original id without appending another assistant message.
    pub(crate) fn receive_review(
        &self,
        thread: &str,
        id: &str,
        report: &Value,
    ) -> Result<(String, Option<Value>)> {
        let tx = self.savepoint("receive_review")?;
        let scope = self.review_scope(thread, id)?;
        if self.ticket_for(scope.row).is_some() {
            return Err(UNAVAILABLE.into());
        }
        scope.validate(report)?;
        if let Some(r) = scope.receipt {
            return Ok((r["id"].as_str().ok_or(INVALID)?.into(), None));
        }
        let rid = Uuid::new_v4().to_string();
        let now = chrono::Utc::now();
        let receipt = json!({"id":rid,"received_at":now.to_rfc3339(),"digest":digest(report),"report":report,"origin":"user_confirmed_external_assessment"});
        changed_thread(tx.execute(
            "UPDATE external_reviews SET receipt=? WHERE review=? AND thread=? AND receipt IS NULL",
            params![receipt.to_string(), id, scope.row],
        ))?;
        material::budget(self, scope.row)?;
        let mut extra = taints::TaintSet::public();
        if value_references_browser_observation(report) {
            extra.insert(taints::TaintClass::LoggedInChrome);
        }
        self.record_evidence_artifact_taints(scope.row, "review", id, &extra)?;
        let message_id = format!("code-review-{rid}");
        let body = notice(id, &rid);
        changed_thread(tx.execute(
            "INSERT INTO lines(thread,user,body,state) VALUES(?,0,?,'')",
            params![scope.row, body],
        ))?;
        let notice_line = tx.last_insert_rowid();
        taints::insert_line_taint(&tx, notice_line, &taints::TaintSet::public())?;
        changed_thread(tx.execute(
            "UPDATE host_messages SET public_id=?,created=? WHERE line=?",
            params![message_id, now.timestamp_millis(), notice_line],
        ))?;
        changed_thread(tx.execute(
            "UPDATE threads SET updated=? WHERE id=?",
            params![now.timestamp_millis(), scope.row],
        ))?;
        tx.commit()?;
        Ok((
            rid,
            Some(
                json!({"type":"code_review.handback.message","thread_id":thread,"message":{
            "id":message_id,"thread_id":thread,"role":"assistant","content":body,"created_at":iso(now.timestamp_millis())}}),
            ),
        ))
    }
}
