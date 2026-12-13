//! The only admissible host comparison is an opted-in, top-frame capture of
//! the active, exact GitHub two-dot URL. Never fetch a URL to fill gaps.
use super::{Result, Store, Value, context::Snapshot, contract, db_error, diff, evidence, json};
use crate::{library::policy::sensitive, store::host_search::redact};
use regex::Regex;
use std::sync::LazyLock;

const BAD: &str = "CODE_COMPARISON_CAPTURE_REQUIRED";
const LIMIT: usize = 24 * 1024;
static URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^https://github\.com/([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+)/compare/([0-9a-f]{40})\.\.([0-9a-f]{40})$").unwrap()
});
pub(crate) fn allowed(url: &str) -> bool {
    URL.captures(url).is_some_and(|g| {
        !matches!(&g[1], "." | "..") && !matches!(&g[2], "." | "..") && g[3] != g[4]
    })
}
fn validate(url: &str, c: &Value, body: &str) -> Result<Vec<Value>> {
    contract::shape(
        c,
        &[
            "schema_version",
            "adapter",
            "repository",
            "base",
            "head",
            "semantics",
            "file_count",
            "additions",
            "deletions",
            "diff_text",
            "manifest",
        ],
    )?;
    let raw = c.to_string();
    let text = c["diff_text"].as_str().ok_or(BAD)?;
    let repo = c["repository"].as_str().ok_or(BAD)?;
    let base = contract::sha(&c["base"])?;
    let head = contract::sha(&c["head"])?;
    if !allowed(url) || url!=format!("{repo}/compare/{base}..{head}") ||
        c["schema_version"]!=1||c["adapter"]!="github_compare_two_dot.v1"||c["semantics"]!="two_dot_trees"||
        body.len()+raw.len()>LIMIT || text!=evidence::normalize(text)||
        sensitive(&text.to_lowercase()) || redact(text).1!=0 || redact(body).1!=0 ||
        text.chars().any(|c|(c.is_control()&&!matches!(c,'\n'|'\t'))||
            matches!(c,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}')){
        return Err(BAD.into())
    }
    let files = diff::parse(text)?;
    let manifest = c["manifest"].as_array().ok_or(BAD)?;
    if files.len() != manifest.len() || c["file_count"] != files.len() {
        return Err(BAD.into());
    }
    let (mut additions, mut deletions) = (0, 0);
    for (file, entry) in files.iter().zip(manifest) {
        let lines = file["lines"].as_array().ok_or(BAD)?;
        let a = lines.iter().filter(|l| l["old_line"].is_null()).count();
        let d = lines.iter().filter(|l| l["new_line"].is_null()).count();
        if !file["old_path"].is_null()
            && !file["new_path"].is_null()
            && file["old_path"] != file["new_path"]
            || *entry
                != json!({"old_path":file["old_path"],"new_path":file["new_path"],"additions":a,"deletions":d})
        {
            return Err(BAD.into());
        }
        additions += a;
        deletions += d;
    }
    if c["additions"] != additions || c["deletions"] != deletions {
        return Err(BAD.into());
    }
    Ok(files)
}

pub(crate) fn capture(data: &Value, expected: &str) -> Result<Value> {
    let p = &data["provenance"];
    if data["review_comparison"] != true
        || p["target"]["url"] != expected
        || p["schema_version"] != 1
        || p["truncated"] != false
        || !matches!(p["channel"].as_str(), Some("isolated" | "cdp"))
        || data["threats_removed"] != json!([])
    {
        return Err(BAD.into());
    }
    let c = &data["codeComparison"];
    validate(expected, c, data["text"].as_str().ok_or(BAD)?)?;
    Ok(c.clone())
}

pub(crate) fn record(tx: &rusqlite::Transaction<'_>, key: &str, data: &mut Value) -> Result<()> {
    if let Some(c) = data
        .as_object_mut()
        .and_then(|d| d.remove("approved_comparison"))
    {
        let mut canonical = c.clone();
        canonical.sort_all_objects();
        let digest = super::digest(&canonical);
        tx.execute(
            "INSERT INTO browser_comparisons(observation,comparison,digest) VALUES(?,?,?)",
            rusqlite::params![key, canonical.to_string(), digest],
        )
        .map_err(db_error)?;
        // The initial reader gets identifiers only. A separate review read
        // is required to disclose the parsed sidecar in a later turn.
        data["comparison_digest"] = json!(digest);
        data["comparison_adapter"] = c["adapter"].clone();
        data["comparison_observation_id"] = json!(key);
        data["comparison_identity"] =
            json!({"repository":c["repository"],"base":c["base"],"head":c["head"]});
    }
    Ok(())
}

impl Snapshot {
    pub(super) fn comparison(
        &mut self,
        db: &Store,
        row: i64,
        identity: &Value,
        key: &str,
    ) -> Result<()> {
        use rusqlite::OptionalExtension;
        let (raw,hash,body,observed,body_hash):(String,String,String,String,String)=db.db.query_row(
            "SELECT c.comparison,c.digest,o.body,o.observed,o.digest FROM browser_comparisons c
             JOIN browser_observations o USING(observation) JOIN browser_unchanged u USING(observation)
             WHERE o.thread=? AND o.origin='https://github.com' AND o.observation=? AND o.truncated=0
             AND length(CAST(c.comparison AS BLOB))+length(CAST(o.body AS BLOB))<=24576",
             rusqlite::params![row,key],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))
             .optional().map_err(db_error)?.ok_or(BAD)?;
        if evidence::sha(&raw) != hash || evidence::sha(&body) != body_hash {
            return Err(BAD.into());
        }
        let c: Value = serde_json::from_str(&raw).map_err(|_| BAD)?;
        let url = format!(
            "{}/compare/{}..{}",
            identity["repository"].as_str().ok_or(BAD)?,
            identity["base"].as_str().ok_or(BAD)?,
            identity["head"].as_str().ok_or(BAD)?
        );
        self.files = validate(&url, &c, &body)?;
        self.hash = Some(evidence::sha(c["diff_text"].as_str().ok_or(BAD)?));
        self.sources.push(json!({"observation_id":key,"observed_at":observed,"url":url,"digest":body_hash,
            "normalization":"NFC_LF","provenance":{"truncated":false,"text_transform":"unchanged"}}));
        self.comparison_digest = Some(hash);
        self.gaps
            .insert("EXTERNAL_REPOSITORY_NOT_INDEPENDENTLY_VERIFIED");
        Ok(())
    }
}
