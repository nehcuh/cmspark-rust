use super::host_search::{
    Field, is_js_space, js_trim, normalize_query, redact, score, search_metadata, utf16_len,
    utf16_prefix,
};
use crate::Result;
use serde_json::{Value, json};
use unicode_segmentation::UnicodeSegmentation;

const SEARCH_LIMIT_DEFAULT: usize = 5;
const SEARCH_LIMIT_MAX: usize = 10;
const SNIPPET_CHARS: usize = 200;
const RECALL_MAX_HITS_DEFAULT: usize = 5;
const RECALL_MAX_HITS_CAP: usize = 12;
const RECALL_TOTAL_CHARS: usize = 4000;
const RECALL_PER_HIT_CHARS: usize = 600;
const RECALL_QUERY_MAX_LEN: usize = 200;
const RECALL_SCAN_PER_MESSAGE: usize = 16_384;
const RECALL_SCAN_TOTAL: usize = 1_048_576;

pub(crate) fn threads(rows: &[Value], current: &str, args: &Value) -> Result<Value> {
    let query = normalize_query(&query_text(args.get("query")));
    if query.is_empty() {
        return Err("query required".to_owned());
    }
    let limit = search_limit(args.get("limit"));
    let rows = rows
        .iter()
        .filter(|row| !same_id(row, current))
        .cloned()
        .collect::<Vec<_>>();
    let frame = search_metadata(
        &rows,
        &json!({"type": "thread.search", "id": "recall", "query": query, "limit": limit}),
    )?;
    let hits = frame["hits"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|hit| {
            let id = hit["thread_id"].as_str().unwrap_or("");
            let alias = redact(hit["alias"].as_str().unwrap_or("")).0;
            json!({
                "thread_id": id,
                "title": if alias.is_empty() { id } else { &alias },
                "alias": alias,
                "updated_at": hit["updated_at"].clone(),
                "snippet": hit["snippet"].clone(),
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"ok": true, "query": query, "hits": hits}))
}

pub(crate) fn knowledge(rows: &[Value], args: &Value) -> Result<Value> {
    let query = normalize_query(&query_text(args.get("query")));
    if query.is_empty() {
        return Err("query required".to_owned());
    }
    let limit = search_limit(args.get("limit"));
    let mut hits = Vec::new();
    for row in rows {
        let Some(id) = first_text(row, &["id", "name"]) else {
            continue;
        };
        let title = first_text(row, &["title", "name"]).unwrap_or(id);
        if title.is_empty() {
            continue;
        }
        let description = row["description"].as_str().map(js_trim).unwrap_or("");
        let tags = string_list(row.get("tags"));
        let mut fields = vec![Field::new(title, 1.0, true)];
        if !description.is_empty() {
            fields.push(Field::new(description, 0.8, false));
        }
        if !tags.is_empty() {
            fields.push(Field::new(tags.join(" "), 0.8, false));
        }
        let score = score(&fields, &query);
        if score <= 0.0 {
            continue;
        }
        let snippet = if description.is_empty() {
            title
        } else {
            description
        };
        hits.push(KnowledgeHit {
            id: id.to_owned(),
            title: title.to_owned(),
            folder: row["folder"].as_str().unwrap_or("").to_owned(),
            snippet: redacted_prefix(snippet, SNIPPET_CHARS),
            score,
        });
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
    hits.truncate(limit);
    let hits = hits
        .into_iter()
        .map(|hit| {
            json!({
                "id": redact(&hit.id).0,
                "title": redact(&hit.title).0,
                "folder": redact(&hit.folder).0,
                "snippet": hit.snippet,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"ok": true, "query": query, "hits": hits}))
}

// Index by immutable line order, not imported timestamps. No full history
// response is built, so a large transcript cannot exhaust the wire budget.
impl super::Store {
    /// Side-effect-free validation of `thread_recall` cursor existence matching `recall_page` (`R19-P1-04`).
    pub(crate) fn validate_recall_cursor(&self, id: i64, args: &Value) -> Result<()> {
        use super::{db_error, params};
        let current = self
            .db
            .query_row(
                "SELECT max(id) FROM lines WHERE thread=? AND user=1",
                [id],
                |row| row.get::<_, Option<i64>>(0),
            )
            .map_err(db_error)?
            .ok_or("没有可检索的对话。")?;
        if let Some(value) = args.get("before_message_id") {
            let token = value.as_str().ok_or("检索位置无效。")?;
            let _ = self
                .db
                .query_row(
                    "SELECT line FROM host_messages WHERE thread=? AND public_id=? AND line<?",
                    params![id, token, current],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(|_| "检索位置已失效，请从最近消息开始。")?;
        }
        Ok(())
    }

    pub(crate) fn recall_page(&self, id: i64, args: &Value) -> Result<Value> {
        use super::{db_error, params};
        let current = self
            .db
            .query_row(
                "SELECT max(id) FROM lines WHERE thread=? AND user=1",
                [id],
                |row| row.get::<_, Option<i64>>(0),
            )
            .map_err(db_error)?
            .ok_or("没有可检索的对话。")?;
        let end = match args.get("before_message_id") {
            None => current,
            Some(value) => {
                let token = value.as_str().ok_or("检索位置无效。")?;
                self.db
                    .query_row(
                        "SELECT line FROM host_messages WHERE thread=? AND public_id=? AND line<?",
                        params![id, token, current],
                        |row| row.get::<_, i64>(0),
                    )
                    .map_err(|_| "检索位置已失效，请从最近消息开始。")?
            }
        };
        let mut query=self.db.prepare(
            "SELECT m.public_id,l.user,l.body,l.state FROM lines l JOIN host_messages m ON m.line=l.id AND m.thread=l.thread
             WHERE l.thread=? AND l.id<? ORDER BY l.id DESC LIMIT 513"
        ).map_err(db_error)?;
        let mut rows = query.query(params![id, end]).map_err(db_error)?;
        let mut messages = vec![];
        let mut budget = 0;
        let mut more = false;
        while let Some(row) = rows.next().map_err(db_error)? {
            let body: String = row.get(2).map_err(db_error)?;
            if messages.len() >= 512
                || (!messages.is_empty() && budget + body.len() > RECALL_SCAN_TOTAL)
            {
                more = true;
                break;
            }
            budget += body.len();
            messages.push(json!({"id":row.get::<_,String>(0).map_err(db_error)?,
                "role":if row.get::<_,bool>(1).map_err(db_error)?{"user"}else{"assistant"},
                "content":body,"interrupted":!row.get::<_,String>(3).map_err(db_error)?.is_empty()}));
        }
        messages.reverse();
        let archive = messages.iter().collect::<Vec<_>>();
        let mut result = scan_archive(&archive, args)?;
        if more && let Some(first) = archive.first() {
            result["next_before_message_id"] = first["id"].clone();
            result["scan_limited"] = json!(true);
        }
        Ok(result)
    }
}

#[cfg(test)]
fn recall(messages: &[Value], args: &Value) -> Result<Value> {
    let mut ordered = messages.iter().collect::<Vec<_>>();
    ordered.sort_by(|a, b| created_at(a).cmp(created_at(b)));
    let end = ordered
        .iter()
        .rposition(|message| message["role"].as_str() == Some("user"))
        .unwrap_or(ordered.len());
    scan_archive(&ordered[..end], args)
}

fn scan_archive(archive: &[&Value], args: &Value) -> Result<Value> {
    let query = query_text(args.get("query"));
    let terms = tokenize_query(utf16_prefix(&query, RECALL_QUERY_MAX_LEN));
    if terms.is_empty() {
        return Ok(json!({"hits": [], "total_scanned": 0, "scan_limited": false}));
    }
    let max_hits = recall_max_hits(args.get("max_hits"));
    let mut scanned = 0;
    let mut total_scanned = 0;
    let mut limited = false;
    let mut candidates = Vec::new();
    for (index, message) in archive.iter().enumerate().rev() {
        if scanned >= RECALL_SCAN_TOTAL {
            limited = true;
            break;
        }
        let available = RECALL_SCAN_PER_MESSAGE.min(RECALL_SCAN_TOTAL - scanned);
        let projection = visible_text(message, available);
        scanned += projection.scanned;
        total_scanned += 1;
        limited |= projection.limited;
        let found = match_terms(&projection.text, &terms);
        if found.score > 0 {
            candidates.push(Candidate {
                index,
                text: projection.text,
                found,
            });
        }
    }
    candidates.sort_by(|a, b| {
        b.found
            .score
            .cmp(&a.found.score)
            .then_with(|| b.index.cmp(&a.index))
    });
    let mut room = RECALL_TOTAL_CHARS;
    let mut hits = Vec::new();
    for candidate in candidates {
        if hits.len() >= max_hits || room < 40 {
            break;
        }
        let limit = RECALL_PER_HIT_CHARS.min(room);
        let Some(window) = excerpt_around(
            &candidate.text,
            candidate.found.at,
            candidate.found.width,
            limit,
        ) else {
            continue;
        };
        let message = archive[candidate.index];
        let mut hit = json!({
            "role": message["role"].as_str().unwrap_or(""),
            "score": candidate.found.score,
            "excerpt": window.excerpt,
            "excerpt_start": window.start,
            "excerpt_end": window.end,
        });
        if let Some(id) = message["id"].as_str() {
            hit["message_id"] = json!(id);
        }
        room -= utf16_len(window.excerpt);
        hits.push((candidate.index, hit));
    }
    let mut chronological = (0..hits.len()).collect::<Vec<_>>();
    chronological.sort_by_key(|&index| hits[index].0);
    for (order, index) in chronological.into_iter().enumerate() {
        hits[index].1["source_order"] = json!(order + 1);
    }
    let hits = hits.into_iter().map(|(_, hit)| hit).collect::<Vec<_>>();
    Ok(json!({
        "hits": hits,
        "total_scanned": total_scanned,
        "scan_limited": limited,
    }))
}

#[cfg(test)]
fn created_at(message: &Value) -> &str {
    message["created_at"].as_str().unwrap_or("")
}

fn same_id(row: &Value, current: &str) -> bool {
    match &row["id"] {
        Value::String(id) => id == current,
        Value::Number(id) => id.to_string() == current,
        _ => false,
    }
}

fn query_text(value: Option<&Value>) -> String {
    fn render(value: &Value) -> String {
        match value {
            Value::Null => String::new(),
            Value::Bool(value) => value.to_string(),
            Value::Number(value) => value.to_string(),
            Value::String(value) => value.clone(),
            Value::Array(values) => values.iter().map(render).collect::<Vec<_>>().join(","),
            Value::Object(_) => "[object Object]".to_owned(),
        }
    }
    value
        .filter(|value| !value.is_null())
        .map(render)
        .unwrap_or_default()
}

fn js_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Null => Some(0.0),
        Value::Bool(value) => Some(u8::from(*value).into()),
        Value::Number(value) => value.as_f64(),
        Value::String(value) => {
            let value = js_trim(value);
            if value.is_empty() {
                Some(0.0)
            } else {
                value.parse().ok()
            }
        }
        Value::Array(values) if values.is_empty() => Some(0.0),
        Value::Array(values) if values.len() == 1 => js_number(Some(&values[0])),
        Value::Array(_) | Value::Object(_) => None,
    }
}

fn search_limit(value: Option<&Value>) -> usize {
    if value
        .is_none_or(|value| value.is_null() || value.as_str().is_some_and(|value| value.is_empty()))
    {
        return SEARCH_LIMIT_DEFAULT;
    }
    js_number(value)
        .filter(|value| value.is_finite())
        .map(|value| value.trunc().clamp(1.0, SEARCH_LIMIT_MAX as f64) as usize)
        .unwrap_or(SEARCH_LIMIT_DEFAULT)
}

fn recall_max_hits(value: Option<&Value>) -> usize {
    js_number(value)
        .filter(|value| value.is_finite() && *value >= 1.0)
        .map(|value| value.floor().min(RECALL_MAX_HITS_CAP as f64) as usize)
        .unwrap_or(RECALL_MAX_HITS_DEFAULT)
}

fn first_text<'a>(row: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| row[*key].as_str().filter(|value| !value.is_empty()))
}

fn string_list(value: Option<&Value>) -> Vec<&str> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(js_trim)
        .filter(|value| !value.is_empty())
        .collect()
}

fn redacted_prefix(text: &str, limit: usize) -> String {
    utf16_prefix(js_trim(&redact(text).0), limit).to_owned()
}

struct KnowledgeHit {
    id: String,
    title: String,
    folder: String,
    snippet: String,
    score: f64,
}

fn is_han(c: char) -> bool {
    ('\u{3400}'..='\u{9FFF}').contains(&c) || ('\u{F900}'..='\u{FAFF}').contains(&c)
}

fn tokenize_query(query: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut add = |term: String| {
        let term = term.to_lowercase();
        if !term.is_empty() && !terms.contains(&term) {
            terms.push(term);
        }
    };
    for part in js_trim(query)
        .split(is_js_space)
        .filter(|part| !part.is_empty())
    {
        add(part.to_owned());
        let mut run = String::new();
        let mut flush = |run: &mut String| {
            let chars = run.chars().collect::<Vec<_>>();
            if chars.len() == 1 {
                add(run.clone());
            } else {
                for pair in chars.windows(2) {
                    add(pair.iter().collect());
                }
            }
            run.clear();
        };
        for c in part.chars() {
            if is_han(c) {
                run.push(c);
            } else {
                flush(&mut run);
            }
        }
        flush(&mut run);
    }
    terms
}

struct Folded {
    text: String,
    byte_offsets: Vec<usize>,
    utf16_offsets: Vec<usize>,
}

fn folded(text: &str) -> Folded {
    let mut out = Folded {
        text: String::new(),
        byte_offsets: Vec::new(),
        utf16_offsets: Vec::new(),
    };
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        for lower in c.to_lowercase() {
            out.text.push(lower);
            out.byte_offsets.push(byte);
            out.utf16_offsets.push(units);
        }
        units += c.len_utf16();
    }
    out
}

#[derive(Default)]
struct Match {
    score: usize,
    at: usize,
    width: usize,
}

fn match_terms(text: &str, terms: &[String]) -> Match {
    let folded = folded(text);
    let mut found = Match::default();
    for term in terms {
        for (start, _) in folded.text.match_indices(term) {
            found.score += 1;
            let first = folded.text[..start].chars().count();
            let last = first + term.chars().count();
            let at = folded.utf16_offsets[first];
            let end = folded
                .utf16_offsets
                .get(last)
                .copied()
                .unwrap_or_else(|| utf16_len(text));
            let width = end - at;
            if width > found.width {
                found.at = at;
                found.width = width;
            }
        }
    }
    found
}

struct Projection {
    text: String,
    scanned: usize,
    limited: bool,
}

fn visible_text(message: &Value, budget: usize) -> Projection {
    if message["interrupted"] == true
        || !matches!(message["role"].as_str(), Some("user" | "assistant"))
    {
        return Projection {
            text: String::new(),
            scanned: 0,
            limited: false,
        };
    }
    let body = without_attachments(message["content"].as_str().unwrap_or(""));
    let length = utf16_len(&body);
    let scanned = length.min(budget);
    let limited = scanned < length;
    let mut prefix = utf16_prefix(&body, scanned);
    if limited {
        prefix = prefix.rfind('\n').map_or("", |end| &prefix[..end]);
    }
    Projection {
        text: js_trim(&redact(prefix).0).to_owned(),
        scanned,
        limited,
    }
}

fn without_attachments(text: &str) -> String {
    const OPEN: &str = "<document filename=\"";
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        out.push_str(&rest[..start]);
        let tail = &rest[start + OPEN.len()..];
        let Some(quote) = tail.find('"') else {
            return out;
        };
        if !tail[quote + 1..].starts_with('>') {
            out.push_str(OPEN);
            rest = tail;
            continue;
        }
        let body = &tail[quote + 2..];
        match body.find("</document>") {
            Some(end) => rest = &body[end + "</document>".len()..],
            None => return out,
        }
    }
    out.push_str(rest);
    out.replace("</document>", "")
}

struct Candidate {
    index: usize,
    text: String,
    found: Match,
}

struct Window<'a> {
    excerpt: &'a str,
    start: usize,
    end: usize,
}

fn excerpt_around(text: &str, at: usize, width: usize, limit: usize) -> Option<Window<'_>> {
    let length = utf16_len(text);
    let mut start = at
        .saturating_sub(limit.saturating_sub(width) / 2)
        .min(length.saturating_sub(limit));
    let mut end = (start + limit).min(length);
    let boundaries = grapheme_boundaries(text);
    for pair in boundaries.windows(2) {
        if pair[0].1 < start && start < pair[1].1 {
            start = pair[1].1;
        }
    }
    end = boundaries
        .iter()
        .take_while(|boundary| boundary.1 <= end)
        .last()
        .map_or(0, |boundary| boundary.1);
    if start > at || end < at + width || end <= start {
        return None;
    }
    let from = byte_at(text, start);
    let to = byte_at(text, end);
    Some(Window {
        excerpt: &text[from..to],
        start,
        end,
    })
}

fn byte_at(text: &str, units: usize) -> usize {
    let mut used = 0;
    for (byte, c) in text.char_indices() {
        if used == units {
            return byte;
        }
        used += c.len_utf16();
    }
    text.len()
}

fn grapheme_boundaries(text: &str) -> Vec<(usize, usize)> {
    let mut units = 0;
    let mut boundaries = vec![(0, 0)];
    for (byte, cluster) in text.grapheme_indices(true) {
        units += utf16_len(cluster);
        boundaries.push((byte + cluster.len(), units));
    }
    boundaries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret() -> String {
        format!("sk-{}", "x".repeat(24))
    }

    fn message(id: &str, role: &str, content: &str, created_at: &str) -> Value {
        json!({
            "id": id,
            "role": role,
            "content": content,
            "interrupted": false,
            "created_at": created_at,
        })
    }

    #[test]
    fn threads_return_only_redacted_other_user_thread_summaries() {
        let key = secret();
        let rows = [
            json!({"id": "self", "alias": "plan current"}),
            json!({"id": "other", "alias": format!("plan password=hunter2 {key}"), "last_message_at": "2026-02-01",
                "digest": {"tldr": format!("发布 api_key=abc {key}"), "tags": ["release"], "bullets": ["plan"]},
                "messages": [{"role": "user", "content": "private body"}]}),
            json!({"id": "worker", "alias": "plan worker", "agent_role": "worker"}),
            json!({"id": "body", "alias": "other topic", "messages": [{"content": "plan private body"}]}),
        ];
        let data = threads(&rows, "self", &json!({"query": "plan"})).unwrap();
        assert_eq!(data["ok"], true);
        assert_eq!(data["query"], "plan");
        assert_eq!(data["hits"].as_array().unwrap().len(), 1);
        assert_eq!(
            data["hits"][0],
            json!({
                "thread_id": "other",
                "title": "plan [REDACTED] [REDACTED]",
                "alias": "plan [REDACTED] [REDACTED]",
                "updated_at": "2026-02-01",
                "snippet": "发布 [REDACTED] [REDACTED]",
            })
        );
        let rendered = data.to_string();
        for absent in ["self", "worker", "hunter2", "abc", &key, "private body"] {
            assert!(!rendered.contains(absent), "{absent}");
        }
        assert_eq!(
            threads(&rows, "self", &json!({"query": "private body"})).unwrap()["hits"],
            json!([])
        );
    }

    #[test]
    fn threads_normalize_queries_and_clamp_limits() {
        let rows = (0..12)
            .map(|n| json!({"id": format!("t{n}"), "alias": format!("release plan {n}")}))
            .collect::<Vec<_>>();
        let data = threads(&rows, "none", &json!({"query": "  RELEASE \n plan  "})).unwrap();
        assert_eq!(data["query"], "RELEASE plan");
        assert_eq!(data["hits"].as_array().unwrap().len(), 5);
        for (raw, expected) in [(json!(0), 1), (json!(99), 10), (json!("3.9"), 3)] {
            let data = threads(&rows, "none", &json!({"query": "plan", "limit": raw})).unwrap();
            assert_eq!(data["hits"].as_array().unwrap().len(), expected);
        }
        for args in [json!({}), json!({"query": "  \n"}), json!({"query": null})] {
            assert_eq!(threads(&rows, "none", &args).unwrap_err(), "query required");
        }
    }

    #[test]
    fn knowledge_searches_only_metadata_and_redacts_every_returned_text() {
        let key = secret();
        let rows = [
            json!({"id": "k1", "title": "Release plan", "description": format!("Roadmap password=hunter2 {key}"),
                "tags": ["delivery"], "folder": "work", "body": "needle body", "credential": "needle credential"}),
            json!({"id": "k2", "title": "Other", "description": "Nothing", "content": "needle"}),
            json!({"name": "k3", "title": "发布计划", "tags": ["微博"]}),
        ];
        let data = knowledge(&rows, &json!({"query": "plan"})).unwrap();
        assert_eq!(data["hits"].as_array().unwrap().len(), 1);
        assert_eq!(
            data["hits"][0],
            json!({"id": "k1", "title": "Release plan", "folder": "work",
                "snippet": "Roadmap [REDACTED] [REDACTED]"})
        );
        let rendered = data.to_string();
        for absent in ["hunter2", &key, "needle", "body", "credential"] {
            assert!(!rendered.contains(absent), "{absent}");
        }
        for query in ["needle", "body", "credential"] {
            assert_eq!(
                knowledge(&rows, &json!({"query": query})).unwrap()["hits"],
                json!([])
            );
        }
        assert_eq!(
            knowledge(&rows, &json!({"query": "发布"})).unwrap()["hits"][0]["id"],
            "k3"
        );
        assert_eq!(
            knowledge(&rows, &json!({"query": "wb"})).unwrap()["hits"],
            json!([]),
            "pinyin initials apply to titles, not tags"
        );
    }

    #[test]
    fn knowledge_applies_limits_and_rejects_empty_queries() {
        let rows = (0..12)
            .map(|n| json!({"id": format!("k{n:02}"), "title": format!("plan {n}")}))
            .collect::<Vec<_>>();
        assert_eq!(
            knowledge(&rows, &json!({"query": "plan"})).unwrap()["hits"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
        assert_eq!(
            knowledge(&rows, &json!({"query": "plan", "limit": 12})).unwrap()["hits"]
                .as_array()
                .unwrap()
                .len(),
            10
        );
        assert_eq!(
            knowledge(&rows, &json!({"query": " ", "limit": 1})).unwrap_err(),
            "query required"
        );
    }

    #[test]
    fn recall_sorts_archive_and_excludes_current_turn_tools_and_attachments() {
        let key = secret();
        let messages = [
            message("current", "user", "current roadmap request", "2026-01-04"),
            message(
                "answer",
                "assistant",
                &format!("旧回答 roadmap {key}"),
                "2026-01-02",
            ),
            message(
                "placeholder",
                "assistant",
                "placeholder roadmap",
                "2026-01-05",
            ),
            message("tool", "tool", "private tool roadmap", "2026-01-00"),
            message("question", "user", "需要回顾 roadmap", "2026-01-01"),
            message(
                "attachment",
                "user",
                "<document filename=\"roadmap.pdf\">private attachment roadmap</document>",
                "2026-01-03",
            ),
        ];
        let data = recall(&messages, &json!({"query": "roadmap"})).unwrap();
        assert_eq!(data["hits"].as_array().unwrap().len(), 2);
        assert_eq!(data["hits"][0]["message_id"], "answer");
        assert_eq!(data["hits"][0]["source_order"], 2);
        assert_eq!(data["hits"][0]["excerpt"], "旧回答 roadmap [REDACTED]");
        assert_eq!(data["hits"][1]["message_id"], "question");
        assert_eq!(data["hits"][1]["source_order"], 1);
        assert_eq!(data["total_scanned"], 4);
        let rendered = data.to_string();
        for absent in [
            "current",
            "placeholder",
            "private",
            "attachment",
            "roadmap.pdf",
            &key,
        ] {
            assert!(!rendered.contains(absent), "{absent}");
        }
    }

    #[test]
    fn recall_matches_cjk_bigrams_and_reports_redacted_utf16_offsets() {
        let messages = [message(
            "m",
            "assistant",
            "🐱 发布计划已经完成，password=abc。",
            "2026-01-01",
        )];
        let data = recall(&messages, &json!({"query": "发布计"})).unwrap();
        assert_eq!(data["hits"].as_array().unwrap().len(), 1);
        assert_eq!(data["hits"][0]["excerpt_start"], 0);
        let expected = "🐱 发布计划已经完成，[REDACTED]";
        assert_eq!(data["hits"][0]["excerpt"], expected);
        assert_eq!(
            data["hits"][0]["excerpt_end"],
            expected.encode_utf16().count()
        );
        assert_eq!(data["hits"][0]["score"], 3);
        assert!(!data.to_string().contains("abc"));
    }

    #[test]
    fn recall_pages_through_old_turns_without_accepting_a_foreign_cursor_or_live_input() {
        use crate::store::Store;
        let db = Store::memory();
        let make = || {
            let t = db.host_create(&json!({"type":"thread.create"})).unwrap();
            db.host_id(t["thread"]["id"].as_str().unwrap(), false)
                .unwrap()
        };
        let id = make();
        let other = make();
        for n in 0..=514 {
            let body = match n {
                0 => "needle oldest",
                514 => "needle current",
                _ => "ignored",
            };
            db.db
                .execute(
                    "INSERT INTO lines(thread,user,body,state) VALUES(?,?,?,'')",
                    rusqlite::params![id, n % 2 == 0, body],
                )
                .unwrap();
        }
        db.db
            .execute(
                "INSERT INTO lines(thread,user,body,state) VALUES(?,1,'other','')",
                [other],
            )
            .unwrap();
        let page = db.recall_page(id, &json!({"query":"needle"})).unwrap();
        assert_eq!(page["total_scanned"], 512);
        assert_eq!(page["hits"], json!([]));
        let next = json!({"query":"needle","before_message_id":page["next_before_message_id"]});
        let result = db.recall_page(id, &next).unwrap();
        assert_eq!(result["total_scanned"], 2);
        assert_eq!(result["hits"][0]["excerpt"], "needle oldest");
        assert!(result.get("next_before_message_id").is_none());
        assert!(db.recall_page(other, &next).is_err());
        assert!(
            db.recall_page(id, &json!({"before_message_id":"unknown","query":"needle"}))
                .is_err()
        );
    }

    #[test]
    fn recall_caps_hits_and_preserves_chronological_source_order() {
        let messages = (0..14)
            .map(|n| {
                message(
                    &format!("m{n}"),
                    if n % 2 == 0 { "user" } else { "assistant" },
                    &format!("needle {n}"),
                    &format!("2026-01-{n:02}"),
                )
            })
            .collect::<Vec<_>>();
        let data = recall(&messages[..13], &json!({"query": "needle", "max_hits": 99})).unwrap();
        let hits = data["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 12);
        assert_eq!(hits[0]["message_id"], "m11");
        assert_eq!(hits[0]["source_order"], 12);
        assert_eq!(hits[11]["message_id"], "m0");
        assert_eq!(hits[11]["source_order"], 1);
        assert_eq!(
            recall(&messages[..13], &json!({"query": "needle", "max_hits": 0})).unwrap()["hits"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
    }

    #[test]
    fn recall_empty_queries_and_non_visible_roles_return_no_content() {
        let messages = [
            message("tool", "tool", "needle tool secret", "2026-01-01"),
            message("system", "system", "needle system secret", "2026-01-02"),
            json!({"id": "structured", "role": "user", "content": [{"text": "needle"}], "created_at": "2026-01-03"}),
        ];
        let empty = recall(&messages, &json!({"query": "  "})).unwrap();
        assert_eq!(
            empty,
            json!({"hits": [], "total_scanned": 0, "scan_limited": false})
        );
        let data = recall(&messages, &json!({"query": "needle"})).unwrap();
        assert_eq!(data["hits"], json!([]));
        assert_eq!(data["total_scanned"], 2);
        assert!(!data.to_string().contains("secret"));
    }

    #[test]
    fn recall_crops_oversized_messages_only_at_complete_lines() {
        let body = format!("needle first\n{}", "x".repeat(RECALL_SCAN_PER_MESSAGE));
        let messages = [
            message("long", "user", &body, "2026-01-01"),
            message("current", "user", "current request", "2026-01-02"),
        ];
        let data = recall(&messages, &json!({"query": "needle"})).unwrap();
        assert_eq!(data["hits"][0]["excerpt"], "needle first");
        assert_eq!(data["scan_limited"], true);
        assert_eq!(data["total_scanned"], 1);

        let unclosed = "<document filename=\"private.pdf\">needle private";
        let data = recall(
            &[message("doc", "user", unclosed, "2026-01-01")],
            &json!({"query": "needle"}),
        )
        .unwrap();
        assert_eq!(data["hits"], json!([]));
    }

    #[test]
    fn excerpt_windows_do_not_split_graphemes() {
        let text = format!("{}needle{}", "a".repeat(300), "👨‍👩‍👧‍👦".repeat(100));
        let window = excerpt_around(&text, 300, 6, RECALL_PER_HIT_CHARS).unwrap();
        assert!(window.excerpt.contains("needle"));
        assert!(!window.excerpt.ends_with('\u{200D}'));
        assert_eq!(window.end - window.start, utf16_len(window.excerpt));
    }
}
