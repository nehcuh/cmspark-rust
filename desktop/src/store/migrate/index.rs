//! Search-only metadata has its own receipt. Changing a label must not change
//! a dialog's identity or orphan an already-linked meeting.
use super::*;
use crate::library::policy::sensitive;
use crate::store::{
    host_search::{redact, utf16_prefix},
    host_threads::manage::parse_digest,
};
use rusqlite::Transaction;
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

pub(super) type Projection = serde_json::Map<String, Value>;

fn label(raw: &str, folder: bool, counts: &mut Counts) -> Option<String> {
    // Check before clipping: a credential near the boundary must not leak a prefix.
    if raw.len() > 1024 {
        counts.skip("分组名或标签过长");
        return None;
    }
    let clean = raw
        .nfc()
        .filter(|c| !(c.is_control() || folder && matches!(c, '/' | '\\')))
        .collect::<String>();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if sensitive(&clean.to_lowercase()) || redact(&clean).1 > 0 {
        counts.masked += 1;
        return None;
    }
    (!clean.is_empty()).then(|| utf16_prefix(&clean, 40).to_owned())
}

fn digest(raw: &Value, fingerprint: Option<&str>, counts: &mut Counts) -> Option<Value> {
    if raw["content_fingerprint"].as_str()? != fingerprint? {
        return None;
    }
    let at = raw["extracted_at"].as_str()?;
    if at.len() > 64 || raw["tldr"].as_str()?.len() > 1024 {
        return None;
    }
    archive::date(at).ok()?;
    for (field, limit) in [("tags", 8), ("bullets", 5)] {
        if let Some(value) = raw.get(field) {
            let items = value.as_array()?;
            if items.len() > limit
                || items
                    .iter()
                    .any(|item| item.as_str().is_none_or(|s| s.len() > 512))
            {
                return None;
            }
        }
    }
    // Match the native indexer. No model, paths, source IDs or arbitrary
    // metadata are copied. Never promote an old summary to a fresh local one.
    let fields = json!({"tldr":raw["tldr"],
        "tags":raw.get("tags").cloned().unwrap_or_else(||json!([])),
        "bullets":raw.get("bullets").cloned().unwrap_or_else(||json!([]))});
    for value in std::iter::once(&fields["tldr"]).chain(
        ["tags", "bullets"]
            .iter()
            .flat_map(|k| fields[*k].as_array().into_iter().flatten()),
    ) {
        let text = value.as_str()?;
        let folded = text.to_lowercase();
        if sensitive(&folded) || redact(text).1 > 0 || folded.contains("<document ") {
            counts.masked += 1;
            return None;
        }
    }
    let mut digest = parse_digest(&fields.to_string()).ok()?;
    digest["extracted_at"] = json!(at);
    digest["stale"] = json!(true);
    Some(digest)
}

pub(super) fn read(
    tags: &Value,
    folder: &Value,
    summary: &Value,
    fingerprint: Option<&str>,
    counts: &mut Counts,
) -> Projection {
    let mut out = Projection::new();
    if let Some(name) = folder.as_str().and_then(|s| label(s, true, counts)) {
        out.insert("topic_folder".into(), json!(name));
    }
    if let Some(items) = tags.as_array() {
        if items.len() > 20 || items.iter().any(|v| !v.is_string()) {
            counts.skip("标签数量或格式不符合要求");
        } else {
            let mut seen = std::collections::HashSet::new();
            let values = items
                .iter()
                .filter_map(|v| label(v.as_str()?, false, counts))
                .filter(|v| seen.insert(v.to_lowercase()))
                .collect::<Vec<_>>();
            if !values.is_empty() {
                out.insert("user_tags".into(), json!(values));
            }
        }
    }
    if !summary.is_null() {
        if let Some(value) = digest(summary, fingerprint, counts) {
            out.insert("digest".into(), value);
        } else {
            counts.skip("旧摘要的来源或格式无法核对");
        }
    }
    out
}

fn receipt(thread_key: &str, fields: &Projection) -> Result<(String, String)> {
    let revision = hash(&serde_json::to_vec(fields).map_err(|_| INVALID)?);
    Ok((
        key("thread-index", thread_key),
        format!("index1:{revision}"),
    ))
}

pub(super) fn missing(
    scan: &mut source::Scan<'_>,
    thread_key: &str,
    fields: &Projection,
) -> Result<bool> {
    if fields.is_empty() {
        return Ok(false);
    }
    let (origin, revision) = receipt(thread_key, fields)?;
    if let Some(old) = scan.known.get(&origin) {
        if *old != revision {
            scan.batch.counts.conflicts += 1;
        }
        return Ok(false);
    }
    Ok(true)
}

// The main database may have newer local user edits. A cleared field (even
// explicit null) wins. The old digest cannot describe an extended conversation.
pub(super) fn save(
    tx: &Transaction<'_>,
    thread_key: &str,
    id: i64,
    lines: usize,
    mut fields: Projection,
) -> Result<()> {
    if fields.is_empty() {
        return Ok(());
    }
    let (origin, revision) = receipt(thread_key, &fields)?;
    let (raw, total): (String, usize) = tx
        .query_row(
            "SELECT metadata,(SELECT count(*) FROM lines WHERE thread=?1)
             FROM host_threads WHERE thread=?1 AND trashed IS NULL",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|_| CHANGED)?;
    let mut data: Projection = serde_json::from_str(&raw).map_err(|_| WRITE)?;
    if total != lines {
        fields.remove("digest");
    }
    for (key, value) in fields {
        data.entry(key).or_insert(value);
    }
    let encoded = Value::Object(data).to_string();
    if encoded.len() > 65536 {
        return Err(LIMIT.into());
    }
    tx.execute(
        "UPDATE host_threads SET metadata=? WHERE thread=?",
        params![encoded, id],
    )
    .map_err(|_| WRITE)?;
    tx.execute(
        "INSERT INTO archive_imports(origin,revision) VALUES (?,?)",
        params![origin, revision],
    )
    .map_err(|_| CHANGED)?;
    Ok(())
}
