//! Immutable, chat-scoped review requests. No checkout, shell,
//! network or implicit evidence. A receipt records a human import, never a pass.
use super::*;
use uuid::Uuid;
pub(crate) mod catalog;
mod contract;
mod draft;
mod evidence;
mod material;
#[cfg(test)]
mod tests;
use contract::{identity, review_id};

const INVALID: &str = "评审范围或报告格式不正确。请核对仓库、提交和未验证的审阅范围。";
const UNAVAILABLE: &str = "评审任务已失效，或当前对话不允许导入。";
const CONFLICT: &str = "该编号已登记不同内容。请新建评审任务。";

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS external_reviews(
        review TEXT PRIMARY KEY, thread INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        request TEXT NOT NULL, identity TEXT NOT NULL, created TEXT NOT NULL,
        receipt TEXT, UNIQUE(thread,request));
        CREATE TABLE IF NOT EXISTS review_assessments(
          review TEXT PRIMARY KEY REFERENCES external_reviews(review) ON DELETE CASCADE, assessment TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS browser_unchanged(
          observation TEXT PRIMARY KEY REFERENCES browser_observations(observation) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS evidence_drafts(
          id TEXT PRIMARY KEY, thread INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
          revision INTEGER NOT NULL, draft TEXT NOT NULL, digest TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS evidence_thread ON evidence_drafts(thread);
        CREATE TABLE IF NOT EXISTS evidence_commands(
          thread INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE, request TEXT NOT NULL, digest TEXT NOT NULL,
          reply TEXT NOT NULL, PRIMARY KEY(thread,request));",
    )
    .map_err(db_error)
}

fn digest(v: &Value) -> String {
    hex::encode(ring::digest::digest(
        &ring::digest::SHA256,
        v.to_string().as_bytes(),
    ))
}

pub(crate) struct Scope {
    row: i64,
    id: String,
    identity: Value,
    created: String,
    receipt: Option<Value>,
    assessment: Option<Value>,
}
impl Scope {
    fn view(&self, include_report: bool) -> Value {
        let mut gaps = vec![
            "HOST_COMPARISON_UNVERIFIED",
            "WEB_DIFF_COVERAGE_UNKNOWN",
            "CODE_DIFF_MISSING",
            "CODE_IDENTITY_UNVERIFIED",
        ];
        if let Some(a) = &self.assessment {
            gaps.push("CMSPARK_ASSESSMENT_NOT_INDEPENDENTLY_VERIFIED");
            if a["report"]["status"] != "completed" {
                gaps.push("CODE_REPORT_PARTIAL");
            }
        }
        if let Some(r) = &self.receipt {
            gaps.extend([
                "EXTERNAL_ASSESSMENT_NOT_INDEPENDENTLY_VERIFIED",
                "CODE_REPORT_REFERENCES_UNVERIFIED",
                "CODE_REPORT_REQUIREMENT_MISSING",
                "CODE_REPORT_DEVELOPMENT_TASK_MISSING",
                "CODE_REPORT_TEST_MISSING",
            ]);
            if r["report"]["status"] != "completed" {
                gaps.push("CODE_REPORT_PARTIAL");
            }
        }
        json!({"review_id":self.id,"created_at":self.created,"repository":self.identity["repository"],
            "base":self.identity["base"],"head":self.identity["head"],"diff_hash":null,"files":[],"sources":[],
            "identity_state":"requested_only","coverage":"unknown","review_ready":false,"untrusted":true,
            "assessment":if include_report {self.assessment.as_ref()} else {None},
            "material_bindings":self.materials().collect::<Vec<_>>(),
            "gaps":gaps,"has_receipt":self.receipt.is_some(),"receipt":if include_report {self.receipt.as_ref()} else {None}})
    }
    pub(crate) fn template(&self) -> String {
        let example = json!({"review_id":self.id,"repository":self.identity["repository"],"base":self.identity["base"],
            "head":self.identity["head"],"diff_hash":null,"status":"partial","summary":"填写实际评审结论和未核实事项",
            "reviewed_files":[],"findings":[],"mappings":[]});
        format!(
            "请仅复核以下范围，不修改文件。仓库、提交身份、文件差异与测试均未经本应用验证。无法核实请保留 partial。请按下列 JSON 结构填写，路径仅使用仓库相对路径。findings 中每项包含 severity、summary、path、side 和 line。请保留空 mappings 和空值 diff_hash。\n{}",
            serde_json::to_string_pretty(&example).expect("JSON")
        )
    }
    pub(crate) fn validate(&self, report: &Value) -> Result<()> {
        contract::report(report, &self.id, &self.identity)?;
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
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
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
        let view = scope.view(false);
        tx.commit().map_err(db_error)?;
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
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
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
        let message_id = format!("code-review-{rid}");
        let body = format!(
            "已确认导入外部评审报告。评审编号 {id}，回执 {rid}。仓库、差异和测试未经核验。可在原对话单独批准 code_review_read 核对。"
        );
        changed_thread(tx.execute(
            "INSERT INTO lines(thread,user,body,state) VALUES(?,0,?,'')",
            params![scope.row, body],
        ))?;
        changed_thread(tx.execute(
            "UPDATE host_messages SET public_id=?,created=? WHERE line=?",
            params![message_id, now.timestamp_millis(), tx.last_insert_rowid()],
        ))?;
        changed_thread(tx.execute(
            "UPDATE threads SET updated=? WHERE id=?",
            params![now.timestamp_millis(), scope.row],
        ))?;
        tx.commit().map_err(db_error)?;
        Ok((
            rid,
            Some(
                json!({"type":"code_review.handback.message","thread_id":thread,"message":{
            "id":message_id,"thread_id":thread,"role":"assistant","content":body,"created_at":iso(now.timestamp_millis())}}),
            ),
        ))
    }
}
