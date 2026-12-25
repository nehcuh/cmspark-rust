use super::{INVALID, Result, Uuid, Value, json};
use crate::{library::policy::sensitive, store::host_search::redact};
use std::collections::HashSet;

pub(super) fn text(value: &Value, max: usize, multiline: bool) -> Result<&str> {
    value.as_str().filter(|s|!s.trim().is_empty() && s.encode_utf16().count()<=max &&
        !s.chars().any(|c|(c.is_control() && !(multiline && c=='\n')) ||
            matches!(c,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}')) &&
        !sensitive(&s.to_lowercase()) && redact(s).1==0).ok_or_else(||INVALID.into())
}
pub(super) fn shape(o: &Value, keys: &[&str]) -> Result<()> {
    if o.as_object()
        .is_none_or(|m| m.len() != keys.len() || keys.iter().any(|k| !m.contains_key(*k)))
    {
        return Err(INVALID.into());
    }
    Ok(())
}

pub(super) fn sha(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| {
            matches!(s.len(), 40 | 64) && s.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
        })
        .ok_or_else(|| INVALID.into())
}
pub(crate) fn review_id(args: &Value) -> Result<&str> {
    shape(args, &["review_id"])?;
    let s = args["review_id"].as_str().ok_or(INVALID)?;
    let id = Uuid::parse_str(s).map_err(|_| INVALID)?;
    if id.is_nil() || s != id.to_string() {
        return Err(INVALID.into());
    }
    Ok(s)
}
pub(crate) fn identity(m: &Value) -> Result<Value> {
    let mut required = vec!["request_id", "repository", "base", "head"];
    let optional = [
        "materials",
        "business_context",
        "diff",
        "identity_citations",
        "comparison_observation_id",
    ];
    required.extend(optional.into_iter().filter(|k| m.get(k).is_some()));
    super::context::parameters(m)?;
    shape(m, &required)?;
    super::material::bindings(m)?;
    let key = text(&m["request_id"], 128, false)?.trim();
    let (base, head) = (sha(&m["base"])?, sha(&m["head"])?);
    let raw = text(&m["repository"], 2048, false)?;
    let url = url::Url::parse(raw).map_err(|_| INVALID)?;
    if base == head
        || base.len() != head.len()
        || !matches!(url.scheme(), "https" | "http")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || raw.contains(['@', '\\', '%'])
        || raw.contains(char::is_whitespace)
        || raw.split('/').any(|s| s == "." || s == "..")
    {
        return Err(INVALID.into());
    }
    let mut path = url.path();
    loop {
        let next = path.trim_end_matches('/').trim_end_matches(".git");
        if next == path {
            break;
        }
        path = next;
    }
    if path.is_empty() || path.contains('%') {
        return Err(INVALID.into());
    }
    let repository = format!("{}{path}", url.origin().ascii_serialization());
    // Enforce the 2048 UTF-16 ceiling on the canonical ASCII/punycode repository URL
    // during initial construction so stored-scope revalidation cannot diverge (`R22-P1-09`).
    if repository.encode_utf16().count() > 2048 {
        return Err(INVALID.into());
    }
    let mut id = json!({"request_id":key,"repository":repository,"base":base,"head":head});
    for k in optional {
        if let Some(v) = m.get(k) {
            id[k] = v.clone();
        }
    }
    Ok(id)
}
pub(super) fn path(s: &Value) -> Result<&str> {
    let s = text(s, 8192, false)?;
    if s.contains(['\\', '"', ':']) || s.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
        return Err(INVALID.into());
    }
    Ok(s)
}
fn items(raw: &Value) -> Result<&[Value]> {
    raw.as_array()
        .filter(|a| a.len() <= 128)
        .map(Vec::as_slice)
        .ok_or_else(|| INVALID.into())
}
pub(super) fn report(m: &Value, id: &str, input: &Value) -> Result<()> {
    shape(
        m,
        &[
            "review_id",
            "repository",
            "base",
            "head",
            "diff_hash",
            "status",
            "summary",
            "reviewed_files",
            "findings",
            "mappings",
        ],
    )?;
    if m.to_string().len() > 64 * 1024
        || m["review_id"] != id
        || ["repository", "base", "head"]
            .iter()
            .any(|k| m[*k] != input[*k])
        || !matches!(m["status"].as_str(), Some("partial" | "completed"))
    {
        return Err(INVALID.into());
    }
    super::context::mapping_shape(m)?;
    text(&m["summary"], 16384, true)?;
    let mut seen = HashSet::new();
    for file in items(&m["reviewed_files"])? {
        if !seen.insert(path(file)?) {
            return Err(INVALID.into());
        }
    }
    for finding in items(&m["findings"])? {
        shape(finding, &["summary", "severity", "path", "side", "line"])?;
        path(&finding["path"])?;
        text(&finding["summary"], 8192, true)?;
        if !matches!(
            finding["severity"].as_str(),
            Some("critical" | "major" | "minor" | "info")
        ) || !matches!(finding["side"].as_str(), Some("old" | "new"))
            || !matches!(finding["line"].as_u64(), Some(1..=9007199254740991))
        {
            return Err(INVALID.into());
        }
    }
    Ok(())
}
