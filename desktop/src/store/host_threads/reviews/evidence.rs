//! Use only a bounded observation already acknowledged in this chat. Offsets
//! count NFC code points including line breaks, never UTF-8 or UTF-16 units.
use super::{INVALID, Result, Store, Uuid, Value, contract, db_error, json, params};
use rusqlite::OptionalExtension;
use std::collections::HashMap;
use unicode_normalization::UnicodeNormalization;

pub(super) fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .nfc()
        .collect()
}

pub(super) fn sha(text: &str) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, text.as_bytes()))
}

pub(super) fn check(c: &Value, member: Option<usize>) -> Result<()> {
    let id = c["observation_id"].as_str().ok_or(INVALID)?;
    let key = Uuid::parse_str(id).map_err(|_| INVALID)?;
    let start = c["start"].as_u64().ok_or(INVALID)?;
    let end = c["end"].as_u64().ok_or(INVALID)?;
    let excerpt = c["excerpt"].as_str().ok_or(INVALID)?;
    if key.is_nil()
        || id != key.to_string()
        || start >= end
        || end > 32768
        || excerpt.len() > 32768
        || crate::store::host_search::redact(excerpt).1>0
        || excerpt.chars().any(|c|(c.is_control()&&!matches!(c,'\n'|'\r'|'\t'))||
            matches!(c,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}'))
        || normalize(excerpt).chars().count() as u64 != end - start
        || c.as_object()
            .is_none_or(|o| o.len() != 4 + usize::from(member.is_some()))
        || member.is_some_and(|n| {
            c["member_index"]
                .as_u64()
                .is_none_or(|index| index >= n as u64)
        })
    {
        return Err(INVALID.into());
    }
    Ok(())
}

pub(super) struct Source {
    text: String,
    indices: Vec<usize>,
    pub meta: Value,
    pub stale: bool,
    pub unchanged: bool,
}
impl Source {
    fn interval(&self, c: &Value) -> Option<(usize, usize)> {
        let start = *self.indices.get(c["start"].as_u64()? as usize)?;
        let end = *self.indices.get(c["end"].as_u64()? as usize)?;
        let text = self.text.get(start..end)?;
        (text == normalize(c["excerpt"].as_str()?)).then_some((start, end))
    }
    pub fn exact(&self, c: &Value) -> bool {
        self.interval(c).is_some()
    }
    pub fn supports(&self, c: &Value, value: &str, token: bool) -> bool {
        let Some((start, end)) = self.interval(c) else {
            return false;
        };
        let needle = normalize(value);
        let part = |ch: char| ch.is_alphanumeric() || "_.:@-".contains(ch);
        !needle.trim().is_empty()
            && self.text[start..end]
                .match_indices(&needle)
                .any(|(offset, v)| {
                    !token
                        || (!self.text[..start + offset]
                            .chars()
                            .next_back()
                            .is_some_and(part)
                            && !self.text[start + offset + v.len()..]
                                .chars()
                                .next()
                                .is_some_and(part))
                })
    }
}
pub(super) struct Evidence<'a> {
    db: &'a Store,
    row: i64,
    sources: HashMap<String, Option<Source>>,
}
impl<'a> Evidence<'a> {
    pub fn new(db: &'a Store, row: i64) -> Self {
        Self {
            db,
            row,
            sources: HashMap::new(),
        }
    }
    pub fn source(&mut self, c: &Value) -> Result<Option<&Source>> {
        use std::collections::hash_map::Entry;
        let id = c["observation_id"].as_str().ok_or(INVALID)?;
        if self.sources.len() >= 128 && !self.sources.contains_key(id) {
            return Err(INVALID.into());
        }
        let item = match self.sources.entry(id.into()) {
            Entry::Occupied(v) => v.into_mut(),
            Entry::Vacant(v) => {
                let record = self.db.db.query_row(
                    "SELECT origin,body,digest,observed,truncated,EXISTS(SELECT 1 FROM browser_unchanged u WHERE u.observation=o.observation)
                     FROM browser_observations o WHERE thread=? AND observation=? AND length(CAST(body AS BLOB))<=32768",
                    params![self.row,id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,
                        r.get::<_,String>(3)?,r.get::<_,bool>(4)?,r.get::<_,bool>(5)?))).optional().map_err(db_error)?;
                let source = if let Some((origin, body, digest, time, truncated, unchanged)) =
                    record
                {
                    if sha(&body) != digest {
                        return Err("BROWSER_SOURCE_STORE_UNAVAILABLE".into());
                    }
                    let observed =
                        chrono::DateTime::parse_from_rfc3339(&time).map_err(|_| INVALID)?;
                    let text = normalize(&body);
                    let indices = text
                        .char_indices()
                        .map(|(index, _)| index)
                        .chain([text.len()])
                        .collect();
                    let age = chrono::Utc::now()
                        .signed_duration_since(observed)
                        .num_seconds();
                    let meta = json!({"observation_id":id,"observed_at":time,"url":origin,"digest":sha(&text),
                        "normalization":"NFC_LF","provenance":{"truncated":truncated,
                        "text_transform":if unchanged{"unchanged"}else{"unknown"}}});
                    Some(Source {
                        text,
                        indices,
                        meta,
                        stale: !(-300..=86400).contains(&age),
                        unchanged,
                    })
                } else {
                    None
                };
                v.insert(source)
            }
        };
        Ok(item.as_ref())
    }
}

pub(super) fn uuid(m: &Value, key: &str) -> Result<String> {
    let raw = contract::text(&m[key], 36, false)?;
    let id = Uuid::parse_str(raw).map_err(|_| INVALID)?;
    if id.is_nil() || raw != id.to_string() {
        return Err(INVALID.into());
    }
    Ok(raw.into())
}
