//! Re-evaluate references against the issuing thread at every access. No URL
//! is fetched, no path is opened and no model can supply a verification flag.
use super::{
    INVALID, Result, Scope, Store, Value,
    contract::{self, shape, text},
    diff,
    evidence::{self, Evidence},
    json,
};
use std::collections::{BTreeSet, HashSet};

fn entries(input: &Value) -> impl Iterator<Item = &Value> {
    input.as_array().into_iter().flatten()
}
fn reference(r: &Value, mapping: bool) -> Result<()> {
    let mut keys = vec!["kind", "external_id", "citation"];
    if mapping {
        keys.push("assessment");
        text(&r["assessment"], 8192, true)?;
    }
    if let Some(commit) = r.get("commit_id") {
        contract::sha(commit)?;
        keys.push("commit_id");
    }
    shape(r, &keys)?;
    if !matches!(
        r["kind"].as_str(),
        Some("requirement" | "development_task" | "test")
    ) {
        return Err(INVALID.into());
    }
    text(&r["external_id"], 8192, false)?;
    evidence::check(&r["citation"], None)
}
pub(super) fn parameters(m: &Value) -> Result<()> {
    if m.to_string().len() > 65536 {
        return Err("CODE_REVIEW_CAPACITY".into());
    }
    if m.get("comparison_observation_id").is_some() {
        evidence::uuid(m, "comparison_observation_id")?;
        if m.get("diff").is_some() {
            return Err(INVALID.into());
        }
    }
    if let Some(c) = m.get("diff") {
        evidence::check(c, None)?;
    }
    if let Some(ids) = m.get("identity_citations") {
        for c in ids.as_array().filter(|a| a.len() <= 8).ok_or(INVALID)? {
            evidence::check(c, None)?;
            if m.get("diff").is_none()
                || c["observation_id"] != m["diff"]["observation_id"]
                || !(c["end"].as_u64() <= m["diff"]["start"].as_u64()
                    || c["start"].as_u64() >= m["diff"]["end"].as_u64())
            {
                return Err("CODE_METADATA_CITATION_INVALID".into());
            }
        }
    }
    if let Some(refs) = m.get("business_context") {
        for r in refs.as_array().filter(|a| a.len() <= 64).ok_or(INVALID)? {
            reference(r, false)?;
        }
    }
    Ok(())
}
pub(super) fn mapping_shape(m: &Value) -> Result<()> {
    if !m["diff_hash"].is_null() {
        let hash = contract::sha(&m["diff_hash"])?;
        if hash.len() != 64 {
            return Err(INVALID.into());
        }
    }
    for v in m["mappings"]
        .as_array()
        .filter(|a| a.len() <= 64)
        .ok_or(INVALID)?
    {
        reference(v, true)?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Snapshot {
    pub files: Vec<Value>,
    pub hash: Option<String>,
    pub sources: Vec<Value>,
    pub partial: bool,
    pub metadata: bool,
    pub comparison_digest: Option<String>,
    pub gaps: BTreeSet<&'static str>,
}
impl Snapshot {
    pub fn new(db: &Store, row: i64, identity: &Value) -> Result<Self> {
        let mut view = Self::default();
        let mut ledger = Evidence::new(db, row);
        for r in entries(&identity["business_context"]) {
            let c = &r["citation"];
            let source = ledger
                .source(c)?
                .ok_or("CODE_REPORT_BUSINESS_CITATION_INVALID")?;
            if !source.supports(c, r["external_id"].as_str().ok_or(INVALID)?, true)
                || r["commit_id"]
                    .as_str()
                    .is_some_and(|s| !source.supports(c, s, true))
            {
                return Err("CODE_REPORT_BUSINESS_CITATION_INVALID".into());
            }
            view.gaps.insert("BUSINESS_MAPPING_IS_ASSESSMENT");
            if source.stale {
                view.gaps.insert("BUSINESS_SOURCE_STALE");
            }
            if source.meta["provenance"]["truncated"] == true {
                view.gaps.insert("BUSINESS_SOURCE_PARTIAL");
            }
            if !source.unchanged {
                view.gaps.insert("SOURCE_TRANSFORM_UNVERIFIED");
            }
            if r["kind"] == "test" && r["commit_id"] != identity["head"] {
                view.gaps.insert("CODE_REPORT_TEST_COMMIT_MISMATCH");
            }
        }
        if let Some(key) = identity["comparison_observation_id"].as_str() {
            view.comparison(db, row, identity, key)?;
            return Ok(view);
        }
        view.gaps
            .extend(["HOST_COMPARISON_UNVERIFIED", "WEB_DIFF_COVERAGE_UNKNOWN"]);
        if let Some(c) = identity.get("diff") {
            let s = ledger
                .source(c)?
                .filter(|s| s.exact(c))
                .ok_or("CODE_DIFF_CITATION_INVALID")?;
            if !s.unchanged {
                return Err("CODE_DIFF_RECAPTURE_REQUIRED".into());
            }
            let patch = evidence::normalize(c["excerpt"].as_str().ok_or(INVALID)?);
            view.files = diff::parse(&patch)?;
            view.hash = Some(evidence::sha(&patch));
            view.sources.push(s.meta.clone());
            view.partial = s.meta["provenance"]["truncated"] == true;
            if view.partial {
                view.gaps.insert("CODE_SOURCE_TRUNCATED");
            }
            view.gaps.insert("CODE_DIFF_CITED_SPAN_ONLY");
            if !entries(&identity["identity_citations"]).all(|citation| s.exact(citation)) {
                return Err("CODE_METADATA_CITATION_INVALID".into());
            }
            view.metadata = ["repository", "base", "head"].into_iter().all(|k| {
                entries(&identity["identity_citations"]).any(|citation| {
                    s.supports(citation, identity[k].as_str().unwrap_or_default(), true)
                })
            });
        } else {
            view.gaps.insert("CODE_DIFF_MISSING");
        }
        if !view.metadata {
            view.gaps.insert("CODE_IDENTITY_UNVERIFIED");
        }
        Ok(view)
    }
}

impl Scope {
    pub(super) fn check_report(&self, r: &Value) -> Result<()> {
        contract::report(r, &self.id, &self.identity)?;
        let snapshot = &self.snapshot;
        if r["diff_hash"] != json!(snapshot.hash) {
            return Err("CODE_REPORT_IDENTITY_MISMATCH".into());
        }
        if snapshot.hash.is_some() {
            let paths: HashSet<_> = snapshot
                .files
                .iter()
                .flat_map(|f| [f["old_path"].as_str(), f["new_path"].as_str()])
                .flatten()
                .collect();
            if entries(&r["reviewed_files"]).any(|v| !v.as_str().is_some_and(|s| paths.contains(s)))
            {
                return Err("CODE_REPORT_FILE_INVALID".into());
            }
            for finding in entries(&r["findings"]) {
                let (path, line) = if finding["side"] == "old" {
                    ("old_path", "old_line")
                } else {
                    ("new_path", "new_line")
                };
                if !snapshot.files.iter().any(|f| {
                    f[path] == finding["path"]
                        && entries(&f["lines"]).any(|v| v[line] == finding["line"])
                }) {
                    return Err("CODE_REPORT_LINE_INVALID".into());
                }
            }
        }
        let mut mapped = HashSet::new();
        for mapping in entries(&r["mappings"]) {
            let mut item = mapping.clone();
            item.as_object_mut().ok_or(INVALID)?.remove("assessment");
            if !entries(&self.identity["business_context"]).any(|r| *r == item)
                || !mapped.insert(item.to_string())
            {
                return Err("CODE_REPORT_CONTEXT_MISMATCH".into());
            }
        }
        Ok(())
    }

    pub(super) fn gaps(&self) -> BTreeSet<&'static str> {
        let mut gaps = self.snapshot.gaps.clone();
        for (row, kind) in [
            (
                &self.receipt,
                "EXTERNAL_ASSESSMENT_NOT_INDEPENDENTLY_VERIFIED",
            ),
            (
                &self.assessment,
                "CMSPARK_ASSESSMENT_NOT_INDEPENDENTLY_VERIFIED",
            ),
        ] {
            let Some(entry) = row else { continue };
            let report = &entry["report"];
            gaps.insert(kind);
            if report["status"] != "completed" {
                gaps.insert("CODE_REPORT_PARTIAL");
            }
            if self.snapshot.hash.is_none() {
                gaps.insert("CODE_REPORT_REFERENCES_UNVERIFIED");
            }
            if self.snapshot.files.iter().any(|f| {
                ["old_path", "new_path"].iter().any(|k| {
                    !f[*k].is_null() && !entries(&report["reviewed_files"]).any(|p| *p == f[*k])
                })
            }) {
                gaps.insert("CODE_REPORT_FILES_MISSING");
            }
            for (kind, reason) in [
                ("requirement", "CODE_REPORT_REQUIREMENT_MISSING"),
                ("development_task", "CODE_REPORT_DEVELOPMENT_TASK_MISSING"),
                ("test", "CODE_REPORT_TEST_MISSING"),
            ] {
                if !entries(&report["mappings"]).any(|r| r["kind"] == kind) {
                    gaps.insert(reason);
                }
            }
            if entries(&report["mappings"]).count()
                < entries(&self.identity["business_context"]).count()
            {
                gaps.insert("CODE_REPORT_CONTEXT_REFERENCES_MISSING");
            }
        }
        gaps
    }
}
