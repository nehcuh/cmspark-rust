use super::{CHANGED, INVALID, Passage, Result, Value, json, passages};
use crate::store::host_search::{redact, utf16_prefix, without_document_tags};
use regex::{Match, Regex, RegexBuilder};

const BODY_CAP: usize = 512 * 1024;
fn excerpt(body: &str, found: Match<'_>, radius: usize) -> Value {
    // Use JavaScript's UTF-16 offsets, and keep a complete Unicode scalar on
    // both edges. A leading ellipsis occupies one additional code unit.
    let mut start = found.start();
    let mut units = 0;
    for ch in body[..start].chars().rev() {
        if units + ch.len_utf16() > radius {
            break;
        }
        units += ch.len_utf16();
        start -= ch.len_utf8();
    }
    let end = found.end() + utf16_prefix(&body[found.end()..], radius).len();
    let lead = if start == 0 { "" } else { "…" };
    let tail = if end == body.len() { "" } else { "…" };
    json!({"body":format!("{lead}{}{tail}",&body[start..end]),
        "highlight":{"start":units+usize::from(start!=0),"length":found.as_str().encode_utf16().count()},
        "truncated":start!=0 || end<body.len()})
}

pub(super) struct Matcher {
    query: String,
    pattern: Regex,
    pub full: bool,
}
impl Matcher {
    pub fn new(raw: &str, full: bool) -> Result<Self> {
        let query = passages::query(raw)?;
        let pattern = RegexBuilder::new(&regex::escape(&query))
            .case_insensitive(true)
            .build()
            .map_err(|_| INVALID)?;
        Ok(Self {
            query,
            pattern,
            full,
        })
    }
    fn metadata(&self, fields: &[String; 3]) -> Option<Value> {
        let labels = ["标题", "描述", "标签"];
        for (i, text) in fields.iter().enumerate() {
            if let Some(found) = self.pattern.find(text) {
                let mut field = excerpt(text, found, 70);
                field["label"] = json!(labels[i]);
                return Some(field);
            }
        }
        fields
            .iter()
            .enumerate()
            .find(|(i, t)| passages::matches_field(t, &self.query, *i == 0))
            .map(|(i, t)| json!({"label":labels[i],"body":utf16_prefix(t,200)}))
    }

    pub fn find(&self, item: Passage, read: bool) -> Option<(f64, Value)> {
        match item {
            Passage::Message {
                thread,
                id,
                title,
                user,
                created,
                body,
            } if self.full => {
                if !self.pattern.is_match(&body) {
                    return None;
                }
                let clean = redact(&without_document_tags(&body)).0;
                let found = self.pattern.find(&clean)?;
                let mut parts = excerpt(&clean, found, if read { 6000 } else { 70 });
                parts["title"] = json!(redact(if title.is_empty() { &thread } else { &title }).0);
                parts["role"] = json!(if user { "user" } else { "assistant" });
                parts["created_at"] = json!(
                    chrono::DateTime::from_timestamp_millis(created)?
                        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                );
                if read {
                    return Some((0., parts));
                }
                Some((
                    0.,
                    json!({"kind":"message","id":thread,"message_id":id,"title":parts["title"],
                    "role":parts["role"],"created_at":parts["created_at"],"snippet":parts["body"]}),
                ))
            }
            Passage::Document { id, meta, body } => {
                let title = redact(
                    meta["title"]
                        .as_str()
                        .or_else(|| meta["name"].as_str())
                        .unwrap_or(&id),
                )
                .0;
                let folder = redact(meta["folder"].as_str().unwrap_or("")).0;
                let description = redact(meta["description"].as_str().unwrap_or("").trim()).0;
                let tags = meta["tags"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|s| redact(s).0)
                    .collect::<Vec<_>>();
                let fields = [title, description, tags.join(" ")];
                let score = passages::relevance(&fields, &self.query);
                if !self.full {
                    let snippet = if fields[1].is_empty() {
                        &fields[0]
                    } else {
                        &fields[1]
                    };
                    return (score > 0.).then(|| {
                        (
                            score,
                            json!({"id":id,"title":fields[0],"folder":folder,
                        "snippet":utf16_prefix(snippet,200),"score":score}),
                        )
                    });
                }
                if !self.pattern.is_match(&body) && score <= 0. {
                    return None;
                }
                let clean = redact(&body).0;
                let found = self.pattern.find(&clean);
                let field = if found.is_none() && score > 0. {
                    self.metadata(&[fields[0].clone(), fields[1].clone(), tags.join(" · ")])
                } else {
                    None
                };
                if found.is_none() && field.is_none() {
                    return None;
                }
                if read {
                    let mut doc = json!({"title":fields[0],"body":clean,"truncated":false});
                    if let Some(m) = found {
                        doc["highlight"] = json!({"start":clean[..m.start()].encode_utf16().count(),"length":m.as_str().encode_utf16().count()});
                        // Match Companion's 512 KiB wire limit after redaction.
                        if clean.len() > BODY_CAP {
                            doc = excerpt(&clean, m, 6000);
                            doc["title"] = json!(fields[0]);
                        }
                    } else {
                        doc["matched_field"] = field?;
                        trim_document(&mut doc);
                    }
                    return Some((score, doc));
                }
                let snippet = if let Some(m) = found {
                    excerpt(&clean, m, 70)["body"].clone()
                } else {
                    let field = field?;
                    json!(format!(
                        "{} · {}",
                        field["label"].as_str()?,
                        field["body"].as_str()?
                    ))
                };
                Some((
                    score,
                    json!({"kind":"knowledge","id":id,"title":fields[0],"folder":folder,"snippet":snippet}),
                ))
            }
            _ => None,
        }
    }
}
fn trim_document(doc: &mut Value) {
    if let Some(body) = doc["body"].as_str()
        && body.len() > BODY_CAP
    {
        doc["body"] = json!(&body[..body.floor_char_boundary(BODY_CAP)]);
        doc["truncated"] = json!(true);
    }
}

pub(super) fn read(matcher: Option<Matcher>, item: Passage) -> Result<Value> {
    let doc = if let Some(matcher) = matcher {
        matcher.find(item, true).ok_or(CHANGED)?.1
    } else if let Passage::Document { id, meta, body } = item {
        let title = redact(meta["title"].as_str().unwrap_or(&id)).0;
        let mut doc = json!({"title":title,"body":redact(&body).0,"truncated":false});
        trim_document(&mut doc);
        doc
    } else {
        return Err(INVALID.into());
    };
    Ok(json!({"doc":doc}))
}
