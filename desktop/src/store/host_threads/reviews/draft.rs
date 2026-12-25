//! The local desktop has no verified enterprise pilot binding. Keep proposals
//! editable and traceable, but never mark them as approved or publish them.
use super::{
    INVALID, Result, Store, UNAVAILABLE, Uuid, Value,
    contract::{shape, text},
    db_error, digest,
    evidence::{self, Evidence},
    json, params,
};
use rusqlite::OptionalExtension;
use std::collections::HashSet;
#[cfg(test)]
mod tests;
mod view;
pub(super) use view::escape;

const DEVELOPMENT: &str = "development_trace.v1";
const CHANGE: &str = "change_material.v1";
const MUTATION_LIMIT: u64 = 128;

fn fields(kind: &str) -> Result<(&'static str, &'static str)> {
    match kind {
        DEVELOPMENT => Ok((
            "requirement.id requirement.revision requirement.acceptance_criteria story.requirement_id story.acceptance_criteria code.repository_id code.commit_id code.pr_id code.requirement_id tests.case_ids tests.requirement_id tests.commit_id tests.run_id tests.outcome tests.source_updated_at tests.criteria_mapping defects.status defects.ids defects.requirement_id",
            "story_requirement code_requirement tests_requirement tests_commit defects_requirement criteria_cases",
        )),
        CHANGE => Ok((
            "target.system_id target.environment release.id release.version release.commit_id release.build_id artifact.id artifact.version artifact.digest artifact.build_id architecture.system_id architecture.revision architecture.dependencies architecture.impact_note runtime.system_id runtime.environment runtime.assets runtime.source_updated_at",
            "release_artifact architecture_target runtime_target",
        )),
        _ => Err(INVALID.into()),
    }
}
fn collection(k: &str) -> bool {
    matches!(
        k,
        "requirement.acceptance_criteria"
            | "story.acceptance_criteria"
            | "tests.case_ids"
            | "tests.criteria_mapping"
            | "defects.ids"
            | "architecture.dependencies"
            | "runtime.assets"
    )
}
fn request(m: &Value) -> Result<&str> {
    text(&m["request_id"], 128, false)
}
fn target(kind: &str, m: &Value) -> Result<()> {
    fields(kind)?;
    text(&m["title"], 512, false)?;
    let t = &m["target"];
    text(&t["environment"], 256, false)?;
    if kind == CHANGE || t.get("business_system_id").is_some() {
        text(&t["business_system_id"], 256, false)?;
        shape(t, &["business_system_id", "environment"])
    } else {
        shape(t, &["environment"])
    }
}

pub(super) fn validate_create(m: &Value) -> Result<()> {
    shape(m, &["kind", "title", "target", "request_id"])?;
    request(m)?;
    target(m["kind"].as_str().ok_or(INVALID)?, m)
}
fn rows<'a>(m: &'a Value, k: &str) -> Result<impl Iterator<Item = (&'a String, &'a Value)>> {
    Ok(m.get(k)
        .map(|v| v.as_object().ok_or(INVALID))
        .transpose()?
        .into_iter()
        .flat_map(|o| o.iter()))
}
fn refs(m: &Value, key: &str, index: Option<usize>) -> Result<()> {
    for c in m[key]
        .as_array()
        .filter(|a| a.len() <= 128)
        .ok_or(INVALID)?
    {
        evidence::check(c, index)?;
    }
    Ok(())
}
fn members(m: &Value, kind: &str) -> Result<()> {
    let (names, relations) = fields(kind)?;
    for (k, v) in rows(m, "fields")? {
        if !names.split_ascii_whitespace().any(|f| k == f) {
            return Err("DRAFT_UPDATE_UNKNOWN_FIELD".into());
        }
        if collection(k) {
            shape(v, &["value", "citations", "coverage_citations"])?;
            let mut seen = HashSet::new();
            if !v["value"].is_null() {
                for item in v["value"]
                    .as_array()
                    .filter(|a| a.len() <= 128)
                    .ok_or(INVALID)?
                {
                    if !seen.insert(evidence::normalize(text(item, 4096, false)?)) {
                        return Err(INVALID.into());
                    }
                }
            }
            refs(v, "citations", Some(seen.len()))?;
            refs(v, "coverage_citations", None)?;
        } else {
            shape(v, &["value", "citations"])?;
            if !v["value"].is_null() {
                text(&v["value"], 8192, true)?;
            }
            refs(v, "citations", None)?;
        }
    }
    for (k, v) in rows(m, "relations")? {
        if !relations.split_ascii_whitespace().any(|r| k == r)
            || matches!(k.as_str(), "story_requirement" | "criteria_cases")
        {
            return Err("INVALID_RELATION".into());
        }
        if v.get("mapping_id").is_some() {
            text(&v["mapping_id"], 128, false)?;
            shape(v, &["citations", "mapping_id"])?;
        } else {
            shape(v, &["citations"])?;
        }
        refs(v, "citations", None)?;
    }
    if let Some(story) = m.get("story_draft_text") {
        if kind != DEVELOPMENT {
            return Err(INVALID.into());
        }
        if !story.is_null() {
            text(story, 16384, true)?;
        }
    }
    Ok(())
}
pub(super) fn validate_update(m: &Value) -> Result<()> {
    evidence::uuid(m, "draft_id")?;
    request(m)?;
    if !matches!(m["expected_revision"].as_u64(), Some(1..=9007199254740991))
        || !["fields", "relations", "story_draft_text"]
            .iter()
            .any(|k| m.get(k).is_some())
        || m.as_object().is_none_or(|o| {
            o.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "request_id"
                        | "expected_revision"
                        | "draft_id"
                        | "fields"
                        | "relations"
                        | "story_draft_text"
                )
            })
        })
    {
        return Err(INVALID.into());
    }
    // Validate before presenting a proposal. The stored kind is authoritative.
    members(m, DEVELOPMENT).or_else(|_| members(m, CHANGE))
}
fn load(db: &Store, row: i64, id: &str) -> Result<Value> {
    let(revision,raw,expected):(u64,String,String)=db.db.query_row(
        "SELECT revision,draft,digest FROM evidence_drafts WHERE id=? AND thread=? AND length(CAST(draft AS BLOB))<=65536",
        params![id,row],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(db_error)?.ok_or("DRAFT_NOT_FOUND")?;
    let draft: Value = serde_json::from_str(&raw).map_err(|_| INVALID)?;
    let kind = draft["kind"].as_str().ok_or(INVALID)?;
    if draft["schema_version"] != 1
        || draft["id"] != id
        || draft["revision"] != revision
        || digest(&draft) != expected
        || !draft["fields"].is_object()
        || !draft["relations"].is_object()
        || draft.as_object().is_none_or(|o| {
            o.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "id" | "kind"
                        | "schema_version"
                        | "revision"
                        | "created_at"
                        | "updated_at"
                        | "title"
                        | "target"
                        | "fields"
                        | "relations"
                        | "story_draft_text"
                )
            })
        })
    {
        return Err(UNAVAILABLE.into());
    }
    target(kind, &draft)?;
    members(&draft, kind)?;
    Ok(draft)
}

pub(super) fn mutate(db: &Store, row: i64, m: &Value, create: bool) -> Result<Value> {
    if create {
        validate_create(m)?;
    } else {
        validate_update(m)?;
    }
    let request = request(m)?;
    let tx = db.savepoint("draft_mutate")?;
    let hash = digest(&json!([create, m]));
    let previous: Option<(String, String)> = tx
        .query_row(
            "SELECT digest,reply FROM evidence_commands WHERE thread=? AND request=?",
            params![row, request],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db_error)?;
    if let Some((old, reply)) = previous {
        if old != hash {
            return Err("IDEMPOTENCY_CONFLICT".into());
        }
        return serde_json::from_str(&reply).map_err(|_| UNAVAILABLE.into());
    }
    let now = chrono::Utc::now().to_rfc3339();
    let draft = if create {
        json!({"schema_version":1,"id":Uuid::new_v4().to_string(),"revision":1,"kind":m["kind"],
            "title":m["title"],"target":m["target"],"created_at":now,"updated_at":now,"fields":{},"relations":{}})
    } else {
        let mut current = load(db, row, m["draft_id"].as_str().ok_or(INVALID)?)?;
        if current["revision"] != m["expected_revision"] {
            return Err("DRAFT_REVISION_CONFLICT".into());
        }
        members(m, current["kind"].as_str().ok_or(INVALID)?)?;
        current["revision"] = json!(current["revision"].as_u64().ok_or(INVALID)? + 1);
        current["updated_at"] = json!(now);
        for key in ["fields", "relations"] {
            for (k, v) in rows(m, key)? {
                current[key][k] = v.clone();
            }
        }
        if let Some(v) = m.get("story_draft_text") {
            current["story_draft_text"] = v.clone();
        }
        current
    };
    let raw = draft.to_string();
    if raw.len() > 65536 {
        return Err("EVIDENCE_CAPACITY".into());
    }
    let id = draft["id"].as_str().ok_or(INVALID)?;
    let rev = draft["revision"].as_u64().ok_or(INVALID)?;
    let hash_draft = digest(&draft);
    let count=if create {
        tx.execute("INSERT INTO evidence_drafts(id,thread,revision,draft,digest)
             SELECT ?1,?2,1,?3,?4 WHERE (SELECT count(*) FROM evidence_drafts WHERE thread=?2)<16",
             params![id,row,raw,hash_draft])
    }else{
        tx.execute("UPDATE evidence_drafts SET revision=?,draft=?,digest=? WHERE thread=? AND id=? AND revision=?",
            params![rev,raw,hash_draft,row,id,rev-1])
    }.map_err(db_error)?;
    if count != 1 {
        return Err("EVIDENCE_CAPACITY".into());
    }
    let checked = view::check(db, row, &draft)?;
    let reply = json!({"draft_id":id,"revision":rev,"ready":false,"gaps":checked["gaps"],"checked_at":checked["checked_at"]});
    if tx
        .execute(
            "INSERT INTO evidence_commands(thread,request,digest,reply) SELECT ?1,?2,?3,?4
        WHERE (SELECT count(*) FROM evidence_commands WHERE thread=?1)<?5",
            params![row, request, hash, reply.to_string(), MUTATION_LIMIT],
        )
        .map_err(db_error)?
        != 1
    {
        return Err("EVIDENCE_CAPACITY".into());
    }
    let mut extra = crate::store::taints::TaintSet::public();
    if super::value_references_browser_observation(&draft) {
        extra.insert(crate::store::taints::TaintClass::LoggedInChrome);
    }
    db.record_evidence_artifact_taints(row, "draft", id, &extra)?;
    tx.commit()?;
    Ok(reply)
}
pub(super) fn read(db: &Store, row: i64, id: &str, render: bool) -> Result<Value> {
    let view = view::check(db, row, &load(db, row, id)?)?;
    if render {
        Ok(json!({"markdown":view::render(&view),"json":view}))
    } else {
        Ok(view)
    }
}
