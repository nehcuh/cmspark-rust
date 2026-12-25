use super::{
    CONFLICT, INVALID, Result, Scope, Store, Value, contract, db_error, digest, draft, evidence,
    json, params,
};
use rusqlite::OptionalExtension;
use std::collections::HashSet;

pub(super) fn bindings(input: &Value) -> Result<()> {
    let mut seen = HashSet::new();
    if let Some(materials) = input.get("materials") {
        for item in materials
            .as_array()
            .filter(|a| a.len() <= 2)
            .ok_or(INVALID)?
        {
            contract::shape(item, &["draft_id", "revision"])?;
            if !seen.insert(evidence::uuid(item, "draft_id")?)
                || !matches!(item["revision"].as_u64(), Some(1..=9007199254740991))
            {
                return Err(INVALID.into());
            }
        }
    }
    Ok(())
}
pub(super) fn budget(db: &Store, row: i64) -> Result<()> {
    let used: u64=db.db.query_row("SELECT coalesce(sum(
      length(CAST(identity AS BLOB))+coalesce(length(CAST(receipt AS BLOB)),0)+coalesce(length(CAST(assessment AS BLOB)),0)
      ),0) FROM external_reviews LEFT JOIN review_assessments USING(review) WHERE thread=?",
      [row],|r|r.get(0)).map_err(db_error)?;
    if used > 2 * 1024 * 1024 {
        return Err("CODE_REVIEW_CAPACITY".into());
    }
    Ok(())
}
impl Scope {
    pub(super) fn materials(&self) -> impl Iterator<Item = &Value> {
        self.identity["materials"].as_array().into_iter().flatten()
    }
    pub(super) fn check_materials(&self, db: &Store) -> Result<()> {
        for binding in self.materials() {
            let id = evidence::uuid(binding, "draft_id")?;
            if draft::read(db, self.row, &id, false)?["draft"]["revision"] != binding["revision"] {
                return Err("CODE_REVIEW_MATERIAL_REVISION_CHANGED".into());
            }
        }
        Ok(())
    }

    pub(super) fn render(&self, db: &Store, id: &str) -> Result<Value> {
        let binding = self
            .materials()
            .find(|b| b["draft_id"] == id)
            .ok_or("CODE_REVIEW_MATERIAL_NOT_BOUND")?;
        let mut material = draft::read(db, self.row, id, true)?;
        let doc = &material["json"]["draft"];
        if doc["revision"] != binding["revision"] {
            return Err("CODE_REVIEW_MATERIAL_REVISION_CHANGED".into());
        }
        let review = self.view(true);
        let mut gaps = material["json"]["gaps"].as_array().ok_or(INVALID)?.clone();
        gaps.extend(review["gaps"].as_array().ok_or(INVALID)?.iter().cloned());
        let development = doc["kind"] == "development_trace.v1";
        let key = if development {
            "code.commit_id"
        } else {
            "release.commit_id"
        };
        let commit = &doc["fields"][key]["value"];
        gaps.push(json!("MATERIAL_CODE_UNVERIFIED"));
        if !commit.is_null() && commit != &self.identity["head"] {
            gaps.push(json!("MATERIAL_COMMIT_MISMATCH"));
        }
        if development {
            gaps.push(json!("MATERIAL_REPOSITORY_UNVERIFIED"));
            if !review["business_context"].as_array().is_some_and(|refs| {
                refs.iter().any(|r| {
                    r["kind"] == "requirement"
                        && r["external_id"] == doc["fields"]["requirement.id"]["value"]
                })
            }) {
                gaps.push(json!("MATERIAL_REQUIREMENT_MISMATCH"));
            }
        } else {
            gaps.push(json!("RELEASE_RELATION_UNVERIFIED"));
        }
        let mut markdown = material["markdown"].as_str().ok_or(INVALID)?.to_string();
        markdown.push_str("\n## 代码评审范围（未独立核验）\n");
        for k in ["repository", "base", "head"] {
            markdown.push_str(&format!(
                "- {k} · {}\n",
                draft::escape(review[k].as_str().ok_or(INVALID)?)
            ));
        }
        for (k, label) in [
            ("assessment", "本机模型评语"),
            ("receipt", "用户确认导入的外部报告"),
        ] {
            let text = if review[k].is_null() {
                "尚未提交".into()
            } else {
                draft::escape(&review[k]["report"].to_string())
            };
            markdown.push_str(&format!("\n### {label}\n{text}\n"));
        }
        markdown.push_str("\n## 核验缺项\n");
        for gap in &gaps {
            markdown.push_str(&format!(
                "- {}\n",
                draft::escape(gap.as_str().ok_or(INVALID)?)
            ));
        }
        let mut data = material["json"].take();
        data["gaps"] = json!(gaps);
        data["code_review"] = review;
        data["review_ready"] = json!(false);
        Ok(json!({"markdown":markdown,"json":data}))
    }

    pub(super) fn assessment(&mut self, db: &Store) -> Result<()> {
        let raw: Option<String> = db
            .db
            .query_row(
                "SELECT assessment FROM review_assessments WHERE review=?",
                [&self.id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(raw) = raw {
            let entry: Value = serde_json::from_str(&raw).map_err(|_| INVALID)?;
            contract::shape(&entry, &["report", "digest"])?;
            self.check_report(&entry["report"])?;
            if digest(&entry["report"]) != entry["digest"] {
                return Err(INVALID.into());
            }
            self.assessment = Some(json!({"origin":"cmspark_assessment","report":entry["report"]}));
        }
        Ok(())
    }
}

impl Store {
    pub(super) fn assess_review(&self, thread: &str, report: &Value) -> Result<Value> {
        let id = evidence::uuid(report, "review_id")?;
        let tx = self.savepoint("assess_review")?;
        let scope = self.review_scope(thread, &id)?;
        scope.check_report(report)?;
        if let Some(existing) = scope.assessment {
            if existing["report"] != *report {
                return Err(CONFLICT.into());
            }
        } else {
            let entry = json!({"digest":digest(report),"report":report});
            tx.execute(
                "INSERT INTO review_assessments(review,assessment) VALUES(?,?)",
                params![id, entry.to_string()],
            )
            .map_err(db_error)?;
            budget(self, scope.row)?;
            let mut extra = crate::store::taints::TaintSet::public();
            if super::value_references_browser_observation(report) {
                extra.insert(crate::store::taints::TaintClass::LoggedInChrome);
            }
            self.record_evidence_artifact_taints(scope.row, "review", &id, &extra)?;
        }
        tx.commit()?;
        Ok(
            json!({"review_id":id,"assessment":{"origin":"cmspark_assessment","report":report},
            "review_ready":false,"untrusted":true}),
        )
    }
}
