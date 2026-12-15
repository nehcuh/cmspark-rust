//! #433 P1 read path: `thread.search` and `thread.peek` for the native host.
//! Ported from companion/src/summoner/read-search.ts and threads/distill.ts.
//!
//! Search scores the alias and the distilled digest (tldr, tags, bullets).
//! Interactive history also prioritizes a public ID supplied by the user.
//! No message body is an input, so none can be an output. Peek is the distilled
//! preview: the same two redaction passes as Companion, at most eight excerpts
//! of 400 UTF-16 units each and 2000 units in total. Pure functions over
//! caller-supplied values: no storage, no file, no model, no network.

use super::{ThreadLookup, valid_thread_id};
use crate::Result;
use serde_json::{Value, json};

const SEARCH: &str = "thread.search";
const SEARCH_RESULT: &str = "thread.search_result";
const PEEK_RESULT: &str = "thread.peek_result";
/// `SUMMONER_SEARCH_LIMIT_MAX` / `SUMMONER_SEARCH_LIMIT_DEFAULT`.
const SEARCH_LIMIT_MAX: usize = 20;
const SEARCH_LIMIT_DEFAULT: usize = 10;
/// `SUMMONER_PEEK_MAX_CHARS`, and the 200 units of `threadSnippet`.
const PEEK_MAX_CHARS: usize = 2000;
const SNIPPET_CHARS: usize = 200;
/// Request limits of bridge/protocol.rs: 120 units of query, 200 of request ID.
const QUERY_MAX_CHARS: usize = 120;
const REQUEST_ID_MAX_CHARS: usize = 200;
/// `MAX_MSGS`, `PER_MSG`, and the 80 units of the title source.
const DISTILL_MSGS: usize = 8;
const DISTILL_PER_MSG: usize = 400;
const DISTILL_TITLE_CHARS: usize = 80;
const REDACTED: &str = "[REDACTED]";
const FALLBACK_TITLE: &str = "对话提炼";
const INVALID_SEARCH_REQUEST: &str = "INVALID_SEARCH_REQUEST";
const INVALID_PEEK_THREAD: &str = "INVALID_PEEK_THREAD";

/// `thread.search`: the complete `thread.search_result` reply to one request.
///
/// `rows` are raw Thread objects. Only `id`, `alias`, `agent_role`, the three
/// timestamps and `digest.{tldr,tags,bullets}` are read. A hit carries `id`,
/// `title`, `updated_at` and a redacted `snippet` taken from `digest.tldr`.
/// Rows the view could not address (worker subtasks, IDs outside the protocol)
/// are left out, so that one bad row cannot fail the whole list.
pub fn search(rows: &[Value], request: &Value) -> Result<Value> {
    search_impl(rows, request, true)
}

/// The model's recall tool retains its title and digest search scope.
pub(super) fn search_metadata(rows: &[Value], request: &Value) -> Result<Value> {
    search_impl(rows, request, false)
}

fn search_impl(rows: &[Value], request: &Value, match_id: bool) -> Result<Value> {
    let (id, raw, limit) = search_request(request)?;
    let query = normalize_query(raw);
    let lookup = if match_id {
        // Retain the original spelling for case-distinct imported IDs.
        // Tokenization and normalization belong to the text score only.
        ThreadLookup::new(js_trim(raw))
    } else {
        ThreadLookup::default()
    };
    let (hits, truncated) = search_thread_rows(rows, &query, lookup, limit);
    let panel_hits=hits.iter().map(|h|json!({"thread_id":h.id,"alias":h.alias,"title":h.title,"updated_at":h.updated_at,"snippet":h.snippet,"score":h.score})).collect::<Vec<_>>();
    let threads = hits
        .into_iter()
        .map(|hit| {
            json!({
                "id": hit.id,
                "title": hit.title,
                "updated_at": hit.updated_at,
                "snippet": hit.snippet,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "type": SEARCH_RESULT,
        "id": id,
        "threads": threads,
        "query":query, "hits":panel_hits,
        "truncated": truncated,
    }))
}

/// `thread.peek`: the complete `thread.peek_result` reply for one thread.
///
/// The reply has no `id`, because the request is not an input. The caller sets
/// it to the request's `id` before sending, and only calls this for a thread
/// it has already authorized.
pub fn peek(thread: &Value, messages: &[Value]) -> Result<Value> {
    let id = id_text(&thread["id"])
        .filter(|id| valid_thread_id(id))
        .ok_or(INVALID_PEEK_THREAD)?;
    let distilled = distill(thread, messages);
    let truncated = utf16_len(&distilled.markdown) > PEEK_MAX_CHARS;
    Ok(json!({
        "type": PEEK_RESULT,
        "ok": true,
        "thread_id": id,
        "title": distilled.title,
        "markdown": utf16_prefix(&distilled.markdown, PEEK_MAX_CHARS),
        "truncated": truncated,
        "redacted_hits": distilled.hits,
    }))
}

// The `thread.search` request as bridge/protocol.rs admits it. Checked again
// here, because a frame can reach this endpoint without passing the bridge.
fn search_request(request: &Value) -> Result<(&str, &str, usize)> {
    let invalid = || Err(INVALID_SEARCH_REQUEST.to_owned());
    let Some(object) = request.as_object() else {
        return invalid();
    };
    if request["type"] != SEARCH {
        return invalid();
    }
    let Some(id) = request["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.encode_utf16().count() <= REQUEST_ID_MAX_CHARS)
    else {
        return invalid();
    };
    let Some(query) = request["query"]
        .as_str()
        .filter(|query| query.encode_utf16().count() <= QUERY_MAX_CHARS)
    else {
        return invalid();
    };
    // Exactly {type, id, query}, or those plus an integer `limit` in 1..=20.
    let limit = match (object.len(), request.get("limit")) {
        (3, None) => SEARCH_LIMIT_DEFAULT,
        (4, Some(limit)) => {
            let Some(limit) = limit
                .as_u64()
                .filter(|limit| (1..=SEARCH_LIMIT_MAX as u64).contains(limit))
            else {
                return invalid();
            };
            limit as usize
        }
        _ => return invalid(),
    };
    Ok((id, query, limit))
}

// ECMAScript text semantics. Companion's limits count UTF-16 code units and
// its whitespace is not Rust's, so the port must not round either differently.

/// `trim()` and regex `\s`: WhiteSpace ∪ LineTerminator. This is not
/// `char::is_whitespace`, which accepts U+0085 and rejects U+FEFF.
pub(super) fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

pub(super) fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

pub(super) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `str.slice(0, units)`. ECMAScript would cut a surrogate pair in two and
/// keep a lone half; a Rust string cannot hold one, so stop before the pair.
pub(crate) fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut used = 0;
    let mut end = 0;
    for c in text.chars() {
        used += c.len_utf16();
        if used > units {
            break;
        }
        end += c.len_utf8();
    }
    &text[..end]
}

/// `normalizeSearchQuery`: trim, 120 units, each run of whitespace to one
/// space, trim.
pub(super) fn normalize_query(raw: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    for c in utf16_prefix(js_trim(raw), QUERY_MAX_CHARS).chars() {
        if is_js_space(c) {
            space = true;
        } else {
            if space && !out.is_empty() {
                out.push(' ');
            }
            space = false;
            out.push(c);
        }
    }
    out
}

// `redactSecrets` from threads/distill.ts. Companion compiles two regular
// expressions. This crate has no regex dependency, so each is a matcher over
// UTF-8 bytes that keeps the semantics the expressions rely on: leftmost
// match, ordered alternatives, greedy quantifiers, `/i` without `u`.

/// One UTF-8 scalar and its length. The input always comes from a `str`.
fn char_at(bytes: &[u8], at: usize) -> Option<(char, usize)> {
    let len = match bytes.get(at)? {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => return None,
    };
    let text = std::str::from_utf8(bytes.get(at..at + len)?).ok()?;
    Some((text.chars().next()?, len))
}

/// Case folding under `/i` without `u`. The patterns are ASCII, so a non-ASCII
/// scalar can only match when `toUpperCase` yields one ASCII letter: the kelvin
/// sign, the long s and the dotless i. Every other scalar folds to nothing.
fn fold_at(bytes: &[u8], at: usize) -> Option<(u8, usize)> {
    Some(match bytes.get(at)? {
        ascii @ 0x00..=0x7F => (ascii.to_ascii_uppercase(), 1),
        0xC4 if bytes.get(at + 1) == Some(&0xB1) => (b'I', 2), // U+0131
        0xC5 if bytes.get(at + 1) == Some(&0xBF) => (b'S', 2), // U+017F
        0xE2 if bytes.get(at + 1) == Some(&0x84) && bytes.get(at + 2) == Some(&0xAA) => {
            (b'K', 3) // U+212A
        }
        _ => return None,
    })
}

/// End of the ASCII literal `word`, matched without regard to ASCII case.
fn literal(bytes: &[u8], at: usize, word: &[u8]) -> Option<usize> {
    word.iter().try_fold(at, |at, expected| {
        let (found, len) = fold_at(bytes, at)?;
        (found == expected.to_ascii_uppercase()).then_some(at + len)
    })
}

/// Character classes of `SENSITIVE_TOKEN_RE`, applied to a folded scalar.
fn is_alnum(folded: u8) -> bool {
    folded.is_ascii_alphanumeric()
}
fn is_word(folded: u8) -> bool {
    is_alnum(folded) || matches!(folded, b'_' | b'-')
}
fn is_github_pat(folded: u8) -> bool {
    is_alnum(folded) || folded == b'_'
}
fn is_slack(folded: u8) -> bool {
    is_alnum(folded) || folded == b'-'
}
fn is_bearer(folded: u8) -> bool {
    is_alnum(folded) || matches!(folded, b'.' | b'_' | b'-')
}

/// End of the longest run of scalars of `class` that starts at `at`.
fn class_run(bytes: &[u8], mut at: usize, class: fn(u8) -> bool) -> usize {
    while let Some((folded, len)) = fold_at(bytes, at) {
        if !class(folded) {
            break;
        }
        at += len;
    }
    at
}

/// End of the longest run of whitespace, or of non-whitespace, from `at`.
fn space_run(bytes: &[u8], mut at: usize, space: bool) -> usize {
    while let Some((c, len)) = char_at(bytes, at) {
        if is_js_space(c) != space {
            break;
        }
        at += len;
    }
    at
}

/// End of `prefix` followed by at least `least` scalars of `class`.
fn prefix_run(
    bytes: &[u8],
    at: usize,
    prefix: &[u8],
    class: fn(u8) -> bool,
    least: usize,
) -> Option<usize> {
    let run = literal(bytes, at, prefix)?;
    let end = class_run(bytes, run, class);
    (end - run >= least).then_some(end)
}

/// End of the `SENSITIVE_TOKEN_RE` match that starts at `at`, if any. Its
/// alternatives begin with distinct literals, so their order only matters
/// inside `api[_-]?key`.
fn token_end(bytes: &[u8], at: usize) -> Option<usize> {
    // sk-[a-zA-Z0-9_-]{8,}
    if let Some(end) = prefix_run(bytes, at, b"sk-", is_word, 8) {
        return Some(end);
    }
    // ghp_[A-Za-z0-9]{20,}
    if let Some(end) = prefix_run(bytes, at, b"ghp_", is_alnum, 20) {
        return Some(end);
    }
    // github_pat_[A-Za-z0-9_]{20,}
    if let Some(end) = prefix_run(bytes, at, b"github_pat_", is_github_pat, 20) {
        return Some(end);
    }
    // xox[baprs]-[A-Za-z0-9-]{8,}
    if let Some(xox) = literal(bytes, at, b"xox")
        && let Some((family, len)) = fold_at(bytes, xox)
        && matches!(family, b'A' | b'B' | b'P' | b'R' | b'S')
        && let Some(end) = prefix_run(bytes, xox + len, b"-", is_slack, 8)
    {
        return Some(end);
    }
    // AKIA[A-Z0-9]{16}
    if let Some(run) = literal(bytes, at, b"AKIA")
        && class_run(bytes, run, is_alnum) - run >= 16
    {
        return Some(run + 16);
    }
    // bearer\s+[a-zA-Z0-9._-]+
    if let Some(bearer) = literal(bytes, at, b"bearer") {
        let spaces = space_run(bytes, bearer, true);
        let end = class_run(bytes, spaces, is_bearer);
        if spaces > bearer && end > spaces {
            return Some(end);
        }
    }
    // (?:api[_-]?key|password)\s*[=:]\s*\S+
    let keyword = if let Some(end) = literal(bytes, at, b"password") {
        Some(end)
    } else {
        literal(bytes, at, b"api").and_then(|api| {
            // The greedy `[_-]?` takes the separator first and gives it back.
            [b"_", b"-"]
                .into_iter()
                .find_map(|separator| {
                    literal(bytes, api, separator).and_then(|at| literal(bytes, at, b"key"))
                })
                .or_else(|| literal(bytes, api, b"key"))
        })
    };
    let after = keyword?;
    let equals = space_run(bytes, after, true);
    if !bytes.get(equals).is_some_and(|c| matches!(c, b'=' | b':')) {
        return None;
    }
    let value = space_run(bytes, equals + 1, true);
    let end = space_run(bytes, value, false);
    (end > value).then_some(end)
}

/// End of `-----BEGIN ` or `-----END `, an optional key type, `PRIVATE KEY-----`.
fn pem_header(bytes: &[u8], at: usize, marker: &[u8]) -> Option<usize> {
    let rest = literal(bytes, at, marker)?;
    let rest = [
        b"RSA ".as_slice(),
        b"DSA ",
        b"OPENSSH ",
        b"EC ",
        b"ENCRYPTED ",
    ]
    .into_iter()
    .find_map(|kind| literal(bytes, rest, kind))
    .unwrap_or(rest);
    literal(bytes, rest, b"PRIVATE KEY-----")
}

/// End of the `PEM_BODY_RE` match that starts at `at`. The lazy body ends at
/// the first END header, or at the end of the input, so a block that lost its
/// END line never leaves key material behind.
fn pem_end(bytes: &[u8], at: usize) -> Option<usize> {
    let mut body = pem_header(bytes, at, b"-----BEGIN ")?;
    while body < bytes.len() {
        if let Some(end) = pem_header(bytes, body, b"-----END ") {
            return Some(end);
        }
        body += char_at(bytes, body)?.1;
    }
    Some(bytes.len())
}

/// `String.prototype.replace(/…/gi, () => "[REDACTED]")` where `matched` gives
/// the end of a match at a scalar boundary. None of the matches is empty.
fn replace_all(text: &str, hits: &mut usize, matched: fn(&[u8], usize) -> Option<usize>) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < bytes.len() {
        match matched(bytes, at).filter(|&end| end > at) {
            Some(end) => {
                out.push_str(REDACTED);
                *hits += 1;
                at = end;
            }
            None => {
                let Some((_, len)) = char_at(bytes, at) else {
                    break;
                };
                out.push_str(&text[at..at + len]);
                at += len;
            }
        }
    }
    out
}

/// `redactSecrets`: the replaced text and the number of replacements. The PEM
/// pass runs first; the token pass alone would leave the base64 body of a
/// BEGIN-only block in the preview.
pub(crate) fn redact(text: &str) -> (String, usize) {
    let mut hits = 0;
    let body = replace_all(text, &mut hits, pem_end);
    // Shield product credentials before the generic alternatives. A
    // preceding sk- token can consume "cmspark-rust-v1" up to its first
    // period, otherwise exposing all 64 hex digits as plain text.
    let mut masked = String::new();
    let mut last = 0;
    for span in crate::library::policy::product_codes(&body) {
        if span.start >= last {
            masked.push_str(&body[last..span.start]);
            masked.push_str(REDACTED);
            hits += 1;
        }
        last = span.end;
    }
    let input = if last == 0 {
        &body
    } else {
        masked.push_str(&body[last..]);
        &masked
    };
    (replace_all(input, &mut hits, token_end), hits)
}

const DOCUMENT_OPEN: &str = "<document filename=\"";

/// `.replace(/<document filename="[^"]*">/g, "")` over one message body.
pub(crate) fn without_document_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(DOCUMENT_OPEN) {
        out.push_str(&rest[..start]);
        let tail = &rest[start + DOCUMENT_OPEN.len()..];
        match tail.find('"') {
            // `[^"]*` cannot cross a quote, and the quote must close with `>`.
            Some(quote) if tail[quote + 1..].starts_with('>') => rest = &tail[quote + 2..],
            _ => {
                out.push_str(DOCUMENT_OPEN);
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

// Search.

/// The fields of `ThreadDigest` that search and distill read. A missing, null
/// or wrongly typed digest reads as absent. Digests are derived, never history.
#[derive(Default)]
struct Digest<'a> {
    tldr: Option<&'a str>,
    tags: Vec<&'a str>,
    bullets: Vec<&'a str>,
}

impl<'a> Digest<'a> {
    fn read(thread: &'a Value) -> Self {
        let mut digest = Self::default();
        let Some(object) = thread["digest"].as_object() else {
            return digest;
        };
        digest.tldr = object
            .get("tldr")
            .and_then(Value::as_str)
            .filter(|tldr| !tldr.is_empty());
        digest.tags = trimmed_list(object.get("tags"));
        digest.bullets = trimmed_list(object.get("bullets"));
        digest
    }
}

/// `Array.isArray(x) ? x.map(t => String(t).trim()).filter(Boolean) : []` for
/// the string items of `value`. Other item types carry no searchable text.
fn trimmed_list(value: Option<&Value>) -> Vec<&str> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(js_trim)
        .filter(|item| !item.is_empty())
        .collect()
}

pub(super) struct Field {
    /// Lowercased text. A CJK query tests containment in it.
    text: String,
    /// Byte ranges of `lowerTokens(text)`. A Latin query tests each token.
    tokens: Vec<(usize, usize)>,
    weight: f64,
    /// Only the alias can earn the pinyin-initial bonus.
    pinyin: bool,
}

impl Field {
    pub(super) fn new(text: impl Into<String>, weight: f64, pinyin: bool) -> Self {
        let text = text.into().to_lowercase();
        Self {
            tokens: token_ranges(&text),
            text,
            weight,
            pinyin,
        }
    }
}

/// `threadSearchFields`: alias, then the joined tags, tldr and bullets.
fn search_fields(alias: &str, digest: &Digest) -> Vec<Field> {
    let mut out = Vec::new();
    if !alias.is_empty() {
        out.push(Field::new(alias, 1.0, true));
    }
    if !digest.tags.is_empty() {
        out.push(Field::new(digest.tags.join(" "), 0.8, false));
    }
    if let Some(tldr) = digest.tldr {
        out.push(Field::new(tldr, 0.5, false));
    }
    if !digest.bullets.is_empty() {
        out.push(Field::new(digest.bullets.join(" "), 0.3, false));
    }
    out
}

fn is_ideograph(c: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&c)
}

/// A scalar of `lowerTokens`: `[a-z0-9一-鿿]` in a lowercased text.
fn is_token_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || is_ideograph(c)
}

/// `lowerTokens`: the byte ranges of the tokens of a lowercased text.
fn token_ranges(lower: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (at, c) in lower.char_indices() {
        if is_token_char(c) {
            start = start.or(Some(at));
        } else if let Some(from) = start.take() {
            out.push((from, at));
        }
    }
    if let Some(from) = start {
        out.push((from, lower.len()));
    }
    out
}

/// Index the first reading of each Chinese character, without allocating
/// permutations for names containing many polyphonic characters.
fn pinyin_initials(text: &str) -> String {
    use pinyin::ToPinyin;
    text.chars()
        .filter(|&ch| is_ideograph(ch))
        .filter_map(|ch| ch.to_pinyin())
        .map(|p| p.first_letter())
        .collect()
}

/// `fieldScore`: 0–1 for one field and one query token.
fn field_score(field: &Field, token: &str, cjk: bool) -> f64 {
    if cjk {
        // A CJK query is one token; a prefix would be meaningless.
        return if field.text.contains(token) { 1.0 } else { 0.0 };
    }
    for &(from, to) in &field.tokens {
        let candidate = &field.text[from..to];
        if candidate.starts_with(token) {
            return 1.0;
        }
        if candidate.contains(token) {
            return 0.5;
        }
    }
    0.0
}

/// `scoreSearchCandidate`: the sum over query tokens, then fields, in that
/// order. Companion adds the same doubles in the same order, so ties fall alike.
pub(super) fn score(fields: &[Field], query: &str) -> f64 {
    let q = js_trim(query).to_lowercase();
    if q.is_empty() {
        return 0.0;
    }
    let cjk = q.chars().any(is_ideograph);
    let ranges = token_ranges(&q);
    let tokens: Vec<&str> = if cjk {
        vec![q.as_str()]
    } else {
        ranges
            .iter()
            .take(6)
            .map(|&(from, to)| &q[from..to])
            .collect()
    };
    let mut score = 0.0;
    for token in tokens {
        for field in fields {
            score += field_score(field, token, cjk) * field.weight;
            if !cjk && field.pinyin && pinyin_initials(&field.text).contains(token) {
                score += 0.6;
            }
        }
    }
    score
}

/// `String(r.id || "")`: a non-empty string, or an integer as decimal text.
fn id_text(value: &Value) -> Option<String> {
    match value {
        Value::String(id) => (!id.is_empty()).then(|| id.clone()),
        Value::Number(number) => number
            .as_u64()
            .filter(|id| *id != 0)
            .map(|id| id.to_string())
            .or_else(|| {
                number
                    .as_i64()
                    .filter(|id| *id < 0)
                    .map(|id| id.to_string())
            }),
        _ => None,
    }
}

/// `last_message_at || updated_at || created_at || null`.
fn stamp(row: &Value) -> Option<String> {
    ["last_message_at", "updated_at", "created_at"]
        .into_iter()
        .find_map(|key| row[key].as_str().filter(|stamp| !stamp.is_empty()))
        .map(str::to_owned)
}

/// `threadSnippet`: only `digest.tldr`, redacted, trimmed, at most 200 units.
fn snippet(digest: &Digest) -> String {
    digest
        .tldr
        .map(|tldr| utf16_prefix(js_trim(&redact(tldr).0), SNIPPET_CHARS).to_owned())
        .unwrap_or_default()
}

struct Hit {
    alias: String,
    id: String,
    title: String,
    updated_at: Option<String>,
    snippet: String,
    score: f64,
}

/// `searchThreadRows`, with the message-router's `isSearchableThreadRow` skip.
/// Returns the first `limit` hits and whether matching rows were left out.
fn search_thread_rows(
    rows: &[Value],
    query: &str,
    lookup: ThreadLookup<'_>,
    limit: usize,
) -> (Vec<Hit>, bool) {
    let mut hits = Vec::new();
    for row in rows {
        // Worker subtasks stay out; the parent, and an orchestrator, stay in.
        if row["agent_role"].as_str() == Some("worker") {
            continue;
        }
        let Some(id) = id_text(&row["id"]).filter(|id| valid_thread_id(id)) else {
            continue;
        };
        let digest = Digest::read(row);
        let alias = js_trim(row["alias"].as_str().unwrap_or(""));
        // All six text tokens together score at most 6 × 3.2. Keep ID
        // hits ahead of text matches, including before the page limit.
        let score =
            score(&search_fields(alias, &digest), query) + f64::from(lookup.rank(&id)) * 32.0;
        if score <= 0.0 {
            continue;
        }
        hits.push(Hit {
            alias: alias.to_owned(),
            title: if alias.is_empty() {
                id.clone()
            } else {
                alias.to_owned()
            },
            id,
            updated_at: stamp(row),
            snippet: snippet(&digest),
            score,
        });
    }
    // Score descending, then the most recently active thread. The sort is
    // stable, as `Array.prototype.sort` is. ISO-8601 stamps order the same by
    // bytes as by `localeCompare`.
    fn updated(hit: &Hit) -> &str {
        hit.updated_at.as_deref().unwrap_or("")
    }
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| updated(b).cmp(updated(a)))
    });
    let truncated = hits.len() > limit;
    hits.truncate(limit);
    (hits, truncated)
}

// Peek.

pub(crate) struct Distilled {
    pub(crate) markdown: String,
    pub(crate) title: String,
    pub(crate) hits: usize,
}

/// `distillThreadMarkdown` over the messages as `peekThreadDistilled` passes
/// them: `role` and a string `content`, everything else dropped.
pub(crate) fn distill(thread: &Value, messages: &[Value]) -> Distilled {
    let digest = Digest::read(thread);
    // Title: the first 80 units of `digest.tldr`, else the trimmed alias.
    let source = match digest.tldr {
        Some(tldr) => utf16_prefix(tldr, DISTILL_TITLE_CHARS).to_owned(),
        None => thread["alias"]
            .as_str()
            .map(js_trim)
            .filter(|alias| !alias.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| FALLBACK_TITLE.to_owned()),
    };
    let (redacted, mut hits) = redact(&source);
    let title = if js_trim(&redacted).is_empty() {
        FALLBACK_TITLE
    } else {
        js_trim(&redacted)
    };
    let mut parts = vec![format!("# {title}"), String::new()];
    if let Some(tldr) = digest.tldr {
        let (text, more) = redact(tldr);
        hits += more;
        parts.push(text);
        parts.push(String::new());
    }
    if !digest.bullets.is_empty() {
        for bullet in &digest.bullets {
            let (line, more) = redact(bullet);
            hits += more;
            parts.push(format!("- {line}"));
        }
        parts.push(String::new());
    }
    let usable: Vec<(&str, &str)> = messages
        .iter()
        .filter_map(|message| {
            let role = message["role"].as_str()?;
            matches!(role, "user" | "assistant")
                .then(|| (role, message["content"].as_str().unwrap_or("")))
        })
        .collect();
    let first = usable.len().saturating_sub(DISTILL_MSGS);
    if first < usable.len() {
        parts.push("## 摘录".to_owned());
        parts.push(String::new());
        for (role, content) in &usable[first..] {
            // Redact the whole body before clipping, so that a secret which
            // straddles the clip is replaced in full and never cut in half.
            let (body, more) = redact(&without_document_tags(content));
            hits += more;
            let clipped = utf16_prefix(&body, DISTILL_PER_MSG);
            if js_trim(clipped).is_empty() {
                continue;
            }
            parts.push(format!(
                "**{}:** {clipped}",
                if *role == "user" { "用户" } else { "助手" }
            ));
            parts.push(String::new());
        }
    }
    let (markdown, more) = redact(&format!("{}\n", js_trim(&parts.join("\n"))));
    Distilled {
        markdown,
        title: title.to_owned(),
        hits: hits + more,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Public base64 filler that stands in for key material in a PEM block.
    const BODY: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEH";

    /// A synthetic credential: `prefix`, then `least` class characters.
    fn secret(prefix: &str, least: usize) -> String {
        format!("{prefix}{}", "x".repeat(least))
    }

    fn message(role: &str, content: &str) -> Value {
        json!({"role": role, "content": content})
    }

    fn request(query: &str) -> Value {
        json!({"type": "thread.search", "id": "view", "query": query})
    }

    fn ids(frame: &Value) -> Vec<&str> {
        frame["threads"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn product_credentials_are_hidden_without_english_word_boundaries() {
        let key = "a3".repeat(32);
        let ws = format!("cmspark-rust-v1.{key}");
        let grant = format!("cmg_{key}");
        for raw in [
            ws.clone(),
            format!("{ws}.23401"),
            format!("{ws}.65535"),
            grant.clone(),
            grant.to_uppercase(),
        ] {
            assert_eq!(
                redact(&format!("配对「{raw}」后。")),
                ("配对「[REDACTED]」后。".into(), 1)
            );
            assert!(crate::library::policy::sensitive(&raw));
        }
        assert_eq!(
            redact(&format!("{ws}.1024{grant}")),
            ("[REDACTED][REDACTED]".into(), 2)
        );
        for prefix in ["sk-0123456789", "password=", "Bearer "] {
            let clean = redact(&format!("{prefix}{ws}.12345")).0;
            assert!(!clean.contains(&key) && !clean.contains("12345"));
        }
        for public in [
            format!("cmspark-rust-v1.{}", &key[..63]),
            format!("cmg_{}z", &key[..63]),
            key,
        ] {
            assert_eq!(redact(&public), (public.clone(), 0));
            assert!(!crate::library::policy::sensitive(&public));
        }
    }

    #[test]
    fn every_secret_family_is_replaced_with_one_hit() {
        let secrets = [
            secret("sk-", 24),
            secret("ghp_", 24),
            secret("github_pat_", 24),
            secret("xoxa-", 24),
            secret("xoxb-", 24),
            secret("xoxp-", 24),
            secret("xoxr-", 24),
            secret("xoxs-", 24),
            format!("AKIA{}", "Z".repeat(16)),
            "Bearer abc.DEF-123_".to_owned(),
            "api_key=abc".to_owned(),
            "API-KEY = abc".to_owned(),
            "apikey:abc".to_owned(),
            "password=abc".to_owned(),
            "PASSWORD : abc".to_owned(),
        ];
        for secret in secrets {
            let (text, hits) = redact(&format!("before {secret} after"));
            assert_eq!((text.as_str(), hits), ("before [REDACTED] after", 1));
        }
    }

    #[test]
    fn tokens_below_their_threshold_and_other_text_stay_intact() {
        let intact = [
            secret("sk-", 7),
            secret("ghp_", 19),
            secret("github_pat_", 19),
            secret("xoxb-", 7),
            secret("xoxz-", 24),
            format!("AKIA{}", "Z".repeat(15)),
            "bearer".to_owned(),
            "bearer   ".to_owned(),
            "bearer\u{85}abc".to_owned(),
            "password".to_owned(),
            "password=".to_owned(),
            "password = \t".to_owned(),
            "apikey".to_owned(),
            "api-xkey=abc".to_owned(),
            "pass word=abc".to_owned(),
            "monkey=doo".to_owned(),
            String::new(),
        ];
        for intact in &intact {
            assert_eq!(redact(intact), (intact.clone(), 0), "{intact:?}");
        }
        // One more character is enough for each family.
        for (prefix, least) in [("sk-", 8), ("ghp_", 20), ("github_pat_", 20), ("xoxb-", 8)] {
            assert_eq!(redact(&secret(prefix, least)), ("[REDACTED]".to_owned(), 1));
        }
        assert_eq!(
            redact(&format!("AKIA{}", "Z".repeat(16))),
            ("[REDACTED]".to_owned(), 1)
        );
    }

    #[test]
    fn matches_need_no_word_boundary_and_take_the_longest_run() {
        let (text, hits) = redact("task-abcdefgh12");
        assert_eq!((text.as_str(), hits), ("ta[REDACTED]", 1));
        let (text, hits) = redact("my_password=abc");
        assert_eq!((text.as_str(), hits), ("my_[REDACTED]", 1));
        let (text, hits) = redact("sk-a_b-c-90!");
        assert_eq!((text.as_str(), hits), ("[REDACTED]!", 1));
        let (text, hits) = redact("password=hunter2 rest of the sentence");
        assert_eq!(
            (text.as_str(), hits),
            ("[REDACTED] rest of the sentence", 1)
        );
        let text = format!(
            "{} and {} and password=x",
            secret("sk-", 8),
            secret("ghp_", 20)
        );
        assert_eq!(
            redact(&text),
            ("[REDACTED] and [REDACTED] and [REDACTED]".to_owned(), 3)
        );
        // One keyword match owns everything up to the next whitespace.
        let text = format!("password={}", secret("sk-", 24));
        assert_eq!(redact(&text), ("[REDACTED]".to_owned(), 1));
        let text = format!("Bearer {}", secret("sk-", 12));
        assert_eq!(redact(&text), ("[REDACTED]".to_owned(), 1));
        let text = format!("{} password=x", secret("sk-", 8));
        assert_eq!(redact(&text), ("[REDACTED] [REDACTED]".to_owned(), 2));
    }

    #[test]
    fn ascii_case_and_ecmascript_whitespace_do_not_hide_a_secret() {
        let secrets = [
            secret("SK-", 16),
            secret("GhP_", 20),
            secret("GitHub_PAT_", 20),
            secret("XoXb-", 16),
            format!("akia{}", "Z".repeat(16)),
            "BEARER\t\n abc".to_owned(),
            "Bearer\u{A0}abc".to_owned(),
            "Bearer\u{3000}abc".to_owned(),
            "Bearer\u{FEFF}abc".to_owned(),
            "API_KEY=abc".to_owned(),
            "Api-Key=abc".to_owned(),
            "Apikey=abc".to_owned(),
            "PASSWORD:abc".to_owned(),
            "password\u{2028}=\u{2029}abc".to_owned(),
        ];
        for secret in secrets {
            assert_eq!(redact(&secret), ("[REDACTED]".to_owned(), 1), "{secret:?}");
        }
    }

    #[test]
    fn the_three_non_ascii_scalars_that_fold_onto_ascii_are_covered() {
        let secrets = [
            format!("\u{17F}k-{}", "x".repeat(8)),
            "pa\u{17F}sword=abc".to_owned(),
            format!("-----BEGIN PR\u{131}VATE KEY-----\n{BODY}"),
            format!("-----BEGIN RSA PRIVATE \u{212A}EY-----\n{BODY}"),
        ];
        for secret in secrets {
            assert_eq!(redact(&secret), ("[REDACTED]".to_owned(), 1), "{secret:?}");
        }
        // Any other non-ASCII scalar breaks the literal, exactly as in V8.
        for intact in [
            "p\u{E4}ssword=abc".to_owned(),
            format!("\u{E4}k-{}", "x".repeat(8)),
            format!("-----BEGIN RSA PRIVATE K\u{E9}Y-----\n{BODY}"),
        ] {
            assert_eq!(redact(&intact), (intact.clone(), 0));
        }
    }

    #[test]
    fn private_key_blocks_go_first_and_a_missing_end_eats_the_rest() {
        for begin in ["", "RSA ", "DSA ", "OPENSSH ", "EC ", "ENCRYPTED "] {
            for end in ["", "RSA ", "DSA ", "OPENSSH ", "EC ", "ENCRYPTED "] {
                let block = format!(
                    "-----BEGIN {begin}PRIVATE KEY-----\n{BODY}\n-----END {end}PRIVATE KEY-----"
                );
                let (text, hits) = redact(&format!("key\n{block}\nthanks"));
                assert_eq!((text.as_str(), hits), ("key\n[REDACTED]\nthanks", 1));
            }
        }
        let open = format!("-----BEGIN OPENSSH PRIVATE KEY-----\n{BODY}");
        // No END line: everything up to the end of the input is key material.
        for text in [open.clone(), format!("{open}\n")] {
            assert_eq!(redact(&text), ("[REDACTED]".to_owned(), 1));
        }
        let (text, hits) = redact(&format!("a\n{open}\n{BODY}"));
        assert_eq!((text.as_str(), hits), ("a\n[REDACTED]", 1));
        // Whatever follows the BEGIN line belongs to the block, tokens included.
        let (text, hits) = redact(&format!("{open}\npassword=abc"));
        assert_eq!((text.as_str(), hits), ("[REDACTED]", 1));
        let closed = format!("{open}\n-----END OPENSSH PRIVATE KEY-----");
        // The PEM pass runs first; the token pass then sees its marker.
        let (text, hits) = redact(&format!("password={closed}"));
        assert_eq!((text.as_str(), hits), ("[REDACTED]", 2));
        let lower = format!("-----begin rsa private key-----\n{BODY}\n-----END PRIVATE KEY-----");
        assert_eq!(redact(&lower), ("[REDACTED]".to_owned(), 1));
        let (text, hits) = redact(&format!("a {closed} b {closed} c"));
        assert_eq!((text.as_str(), hits), ("a [REDACTED] b [REDACTED] c", 2));
        let intact = [
            format!("-----BEGIN PUBLIC KEY-----\n{BODY}\n-----END PUBLIC KEY-----"),
            format!("-----BEGIN CERTIFICATE-----\n{BODY}\n-----END CERTIFICATE-----"),
            format!("-----BEGIN EC PUBLIC KEY-----\n{BODY}"),
            "BEGIN PRIVATE KEY-----".to_owned(),
            format!("-----BEGIN  PRIVATE KEY-----\n{BODY}"),
            format!("-----BEGIN PRIVATE KEY-\n{BODY}"),
            format!("-----BEGIN PRIVATE KEY -----\n{BODY}"),
        ];
        for intact in &intact {
            assert_eq!(redact(intact), (intact.clone(), 0), "{intact:?}");
        }
    }

    #[test]
    fn document_tags_are_stripped_before_a_message_is_distilled() {
        assert_eq!(
            without_document_tags(r#"<document filename="a.pdf">body</document>"#),
            "body</document>"
        );
        assert_eq!(
            without_document_tags("<document filename=\"a\">x<document filename=\"b\">y"),
            "xy"
        );
        assert_eq!(
            without_document_tags("<document filename=\"报告\nfinal.pdf\">tail"),
            "tail"
        );
        assert_eq!(without_document_tags(r#"<document filename="">""#), r#"""#);
        for intact in [
            r#"<document filename=a.pdf>body"#,
            r#"<document filename="a.pdf"x>body"#,
            r#"<DOCUMENT filename="a.pdf">body"#,
            r#"<document  filename="a.pdf">body"#,
        ] {
            assert_eq!(without_document_tags(intact), intact);
        }
        let distilled = distill(
            &Value::Null,
            &[message(
                "user",
                r#"<document filename="报告.pdf">正文</document>"#,
            )],
        );
        assert_eq!(
            distilled.markdown,
            "# 对话提炼\n\n## 摘录\n\n**用户:** 正文</document>\n"
        );
    }

    #[test]
    fn javascript_text_semantics_are_kept() {
        assert_eq!(js_trim("\u{FEFF} \u{3000}x\u{A0}\n"), "x");
        assert_eq!(js_trim("\u{85}x\u{85}"), "\u{85}x\u{85}");
        let cat = "a\u{1F431}b";
        assert_eq!((utf16_prefix(cat, 0), utf16_prefix(cat, 1)), ("", "a"));
        assert_eq!(
            (utf16_prefix(cat, 2), utf16_prefix(cat, 3)),
            ("a", "a\u{1F431}")
        );
        assert_eq!(utf16_prefix(cat, 99), cat);
        assert_eq!(utf16_len("a\u{1F431}"), 3);
        assert_eq!(normalize_query("  a \n\t b   \u{3000}c "), "a b c");
        assert_eq!(
            normalize_query(&format!("{} x", "中".repeat(125))),
            "中".repeat(120)
        );
        assert_eq!(normalize_query(" \t\n"), "");
    }

    #[test]
    fn distill_renders_title_digest_and_the_last_eight_turns() {
        let thread = json!({"id": "t1", "alias": "发布计划", "digest": {
            "tldr": "本周五发布 v2", "tags": ["发布"], "bullets": ["确认时间", "通知团队"]}});
        let messages = [
            message("user", "什么时候发布？"),
            message("assistant", "周五。"),
        ];
        let distilled = distill(&thread, &messages);
        assert_eq!(distilled.title, "本周五发布 v2");
        assert_eq!(
            distilled.markdown,
            "# 本周五发布 v2\n\n本周五发布 v2\n\n- 确认时间\n- 通知团队\n\n## 摘录\n\n\
             **用户:** 什么时候发布？\n\n**助手:** 周五。\n"
        );
        assert_eq!(distilled.hits, 0);

        let mut messages = Vec::new();
        for turn in 0..6 {
            messages.push(message("user", &format!("问题{turn}")));
            messages.push(message("assistant", &format!("回答{turn}")));
        }
        messages.push(message("tool", "tool output"));
        messages.push(message("system", "system prompt"));
        let distilled = distill(&json!({"alias": " 对话 "}), &messages);
        assert_eq!(
            distilled.markdown,
            "# 对话\n\n## 摘录\n\n**用户:** 问题2\n\n**助手:** 回答2\n\n**用户:** 问题3\n\n\
             **助手:** 回答3\n\n**用户:** 问题4\n\n**助手:** 回答4\n\n**用户:** 问题5\n\n\
             **助手:** 回答5\n"
        );
        for absent in ["问题0", "问题1", "回答1", "tool output", "system prompt"] {
            assert!(!distilled.markdown.contains(absent), "{absent}");
        }
        assert_eq!(distill(&Value::Null, &[]).markdown, "# 对话提炼\n");
        let distilled = distill(&json!({"digest": null}), &[message("assistant", "好")]);
        assert_eq!(
            distilled.markdown,
            "# 对话提炼\n\n## 摘录\n\n**助手:** 好\n"
        );
    }

    #[test]
    fn distill_takes_the_title_from_the_digest_then_the_alias() {
        let title = |thread: &Value| distill(thread, &[]).title;
        assert_eq!(
            title(&json!({"alias": "别名", "digest": {"tldr": "要".repeat(100)}})),
            "要".repeat(80)
        );
        assert_eq!(title(&json!({"alias": " 别名 "})), "别名");
        assert_eq!(title(&json!({"alias": " \t "})), "对话提炼");
        assert_eq!(title(&json!({})), "对话提炼");
        assert_eq!(title(&json!({"digest": {"tldr": " \t "}})), "对话提炼");
        assert_eq!(title(&json!({"alias": 7})), "对话提炼");
        assert_eq!(title(&json!({"alias": secret("sk-", 24)})), "[REDACTED]");
        assert_eq!(
            title(&json!({"digest": {"tldr": "计划 password=abc"}})),
            "计划 [REDACTED]"
        );
        assert_eq!(
            title(&json!({"digest": {"tldr": "password=abc"}})),
            "[REDACTED]"
        );
    }

    #[test]
    fn distill_clips_each_excerpt_to_400_utf16_units_after_redaction() {
        let head = "# 对话提炼\n\n## 摘录\n\n**用户:** ";
        let body = |content: &str| {
            let markdown = distill(&Value::Null, &[message("user", content)]).markdown;
            markdown
                .strip_prefix(head)
                .unwrap()
                .strip_suffix('\n')
                .unwrap()
                .to_owned()
        };
        assert_eq!(body(&format!("{}tail", "中".repeat(400))), "中".repeat(400));
        assert_eq!(body(&"\u{1F431}".repeat(201)), "\u{1F431}".repeat(200));
        assert_eq!(
            body(&format!("{}\u{1F431}tail", "中".repeat(399))),
            "中".repeat(399)
        );
        assert_eq!(body(&"\u{1F431}".repeat(199)), "\u{1F431}".repeat(199));

        // Redaction covers the whole body. A secret that straddles the clip is
        // replaced in full, and only the marker itself may be cut.
        let key = secret("sk-", 24);
        let content = format!("{}{key} visible", "a".repeat(395));
        let distilled = distill(&Value::Null, &[message("user", &content)]);
        assert_eq!(distilled.hits, 1);
        assert_eq!(
            distilled.markdown,
            format!("{head}{}[REDA\n", "a".repeat(395))
        );

        let key = format!("-----BEGIN PRIVATE KEY-----\n{BODY}");
        let content = format!("{}{key}", "a".repeat(380));
        let distilled = distill(&Value::Null, &[message("assistant", &content)]);
        assert_eq!(distilled.hits, 1);
        assert_eq!(
            distilled.markdown,
            format!(
                "# 对话提炼\n\n## 摘录\n\n**助手:** {}[REDACTED]\n",
                "a".repeat(380)
            )
        );
    }

    #[test]
    fn distill_counts_every_redaction_in_the_digest_and_the_excerpt() {
        let key = secret("sk-", 24);
        let thread = json!({"alias": key, "digest": {"tldr": format!("计划 {key}"), "bullets": [
            "安全", "密码 password=abc", secret("xoxb-", 9)]}});
        let messages = [
            message("user", &secret("ghp_", 22)),
            message("assistant", "干净"),
        ];
        let distilled = distill(&thread, &messages);
        assert_eq!(distilled.title, "计划 [REDACTED]");
        assert_eq!(
            distilled.markdown,
            "# 计划 [REDACTED]\n\n计划 [REDACTED]\n\n- 安全\n- 密码 [REDACTED]\n- [REDACTED]\n\n\
             ## 摘录\n\n**用户:** [REDACTED]\n\n**助手:** 干净\n"
        );
        assert_eq!(distilled.hits, 5);
    }

    #[test]
    fn distill_skips_empty_excerpts_but_keeps_the_excerpt_heading() {
        let messages = [
            message("user", " \t\n"),
            message("assistant", ""),
            json!({"role": "user", "content": {"text": "nested"}}),
            json!({"content": "no role"}),
            json!({"role": 7, "content": "numeric role"}),
            json!({"role": "tool", "content": "tool"}),
            json!({"role": "USER", "content": "upper"}),
        ];
        let distilled = distill(&Value::Null, &messages);
        assert_eq!(distilled.markdown, "# 对话提炼\n\n## 摘录\n");
        assert_eq!((distilled.title.as_str(), distilled.hits), ("对话提炼", 0));
    }

    #[test]
    fn digest_fields_read_only_strings() {
        let thread =
            json!({"digest": {"tldr": "", "tags": [" a ", "", 7, null, "b"], "bullets": "x"}});
        let digest = Digest::read(&thread);
        assert_eq!(
            (digest.tldr, digest.tags, digest.bullets),
            (None, vec!["a", "b"], vec![])
        );
        let thread = json!({"digest": "{\"tldr\":\"serialized\"}"});
        assert_eq!(Digest::read(&thread).tldr, None);
        assert_eq!(Digest::read(&Value::Null).tldr, None);
    }

    #[test]
    fn peek_is_the_protocol_frame_with_only_the_distilled_preview() {
        let thread = json!({"id": "t_1", "alias": "发布计划", "updated_at": "2026-12-12T12:29:26.977Z",
            "digest": {"tldr": "本周五发布"}});
        let frame = peek(&thread, &[message("user", "什么时候发布？")]).unwrap();
        assert_eq!(
            frame,
            json!({
            "type": "thread.peek_result", "ok": true, "thread_id": "t_1", "title": "本周五发布",
            "markdown": "# 本周五发布\n\n本周五发布\n\n## 摘录\n\n**用户:** 什么时候发布？\n",
            "truncated": false, "redacted_hits": 0})
        );
        // No request ID, no messages, no digest, no timestamps.
        assert_eq!(
            frame.as_object().unwrap().keys().collect::<Vec<_>>(),
            [
                "type",
                "ok",
                "thread_id",
                "title",
                "markdown",
                "truncated",
                "redacted_hits"
            ]
        );
        let frame = peek(&json!({"id": "t_2", "alias": "闲聊"}), &[]).unwrap();
        assert_eq!(
            (frame["markdown"].as_str(), frame["title"].as_str()),
            (Some("# 闲聊\n"), Some("闲聊"))
        );
    }

    #[test]
    fn peek_never_returns_tool_system_or_older_messages() {
        let mut messages = Vec::new();
        for turn in 0..7 {
            messages.push(message("user", &format!("old question {turn}")));
            messages.push(message("assistant", &format!("old answer {turn}")));
        }
        messages.push(message("tool", "private tool output"));
        messages.push(message("system", "private system prompt"));
        messages.push(
            json!({"role": "user", "content": ["nested"], "reasoning_content": "private thinking"}),
        );
        messages.push(message("assistant", "latest answer"));
        let frame = peek(&json!({"id": "t"}), &messages).unwrap();
        let preview = frame["markdown"].as_str().unwrap();
        assert!(preview.ends_with("**助手:** latest answer\n"));
        assert!(preview.contains("old question 4"));
        assert!(
            !preview.contains("old answer 3")
                && !preview.contains("private")
                && !preview.contains("nested")
        );
    }

    #[test]
    fn peek_redacts_every_surface_and_caps_the_preview_at_2000_utf16_units() {
        let key = secret("sk-", 24);
        let thread = json!({"id": "t", "alias": key, "digest": {
            "tldr": format!("摘要 {key}"), "bullets": ["密码 password=hunter2"]}});
        let messages = [
            message("user", &format!("api_key=hunter3 {key}")),
            message(
                "assistant",
                &format!("-----BEGIN RSA PRIVATE KEY-----\n{BODY}"),
            ),
        ];
        let frame = peek(&thread, &messages).unwrap();
        assert_eq!(
            frame["markdown"],
            "# 摘要 [REDACTED]\n\n摘要 [REDACTED]\n\n- 密码 [REDACTED]\n\n\
             ## 摘录\n\n**用户:** [REDACTED] [REDACTED]\n\n**助手:** [REDACTED]\n"
        );
        assert_eq!(
            (
                frame["title"].as_str(),
                frame["redacted_hits"].as_u64(),
                frame["truncated"].as_bool()
            ),
            (Some("摘要 [REDACTED]"), Some(6), Some(false))
        );
        let text = frame.to_string();
        for absent in [&key, "hunter2", "hunter3", BODY, "api_key"] {
            assert!(!text.contains(absent), "{absent}");
        }

        let messages: Vec<Value> = (0..8)
            .map(|n| {
                message(
                    if n % 2 == 0 { "user" } else { "assistant" },
                    &format!("{n}{}", "中".repeat(500)),
                )
            })
            .collect();
        let full = distill(&thread, &messages).markdown;
        assert!(utf16_len(&full) > PEEK_MAX_CHARS);
        let frame = peek(&thread, &messages).unwrap();
        let markdown = frame["markdown"].as_str().unwrap();
        assert_eq!(frame["truncated"], true);
        assert_eq!(
            (utf16_len(markdown), markdown.chars().count()),
            (PEEK_MAX_CHARS, PEEK_MAX_CHARS)
        );
        assert_eq!(markdown, utf16_prefix(&full, PEEK_MAX_CHARS));

        // Four full excerpts put the 2000th unit inside the fifth one, where a
        // secret starts at unit 1995. Redaction runs before the cut.
        let fill = "a".repeat(400);
        let mut messages = vec![message("user", &fill); 4];
        let target = json!({"id":"t"});
        messages.push(message("user", "X"));
        let prefix = distill(&target, &messages).markdown.rfind('X').unwrap();
        let units = utf16_len(&distill(&target, &messages).markdown[..prefix]);
        let last = "b".repeat(PEEK_MAX_CHARS - units - 5);
        messages[4] = message("user", &format!("{last}{key} tail"));
        let frame = peek(&json!({"id": "t"}), &messages).unwrap();
        let markdown = frame["markdown"].as_str().unwrap();
        assert_eq!(
            (
                frame["truncated"].as_bool(),
                frame["redacted_hits"].as_u64()
            ),
            (Some(true), Some(1))
        );
        assert_eq!(
            (utf16_len(markdown), markdown.ends_with("[REDA")),
            (PEEK_MAX_CHARS, true)
        );
        assert!(!markdown.ends_with(']'));
    }

    #[test]
    fn peek_requires_an_addressable_thread_id() {
        let key = secret("sk-", 24);
        let unaddressable = [
            json!({}),
            json!({"id": ""}),
            json!({"id": "../x"}),
            json!({"id": "a b"}),
            json!({"id": "x".repeat(65)}),
            json!({"id": true}),
            json!({"id": 0}),
            json!({"id": 1.5}),
            json!({"id": null}),
            json!({"alias": key, "digest": {"tldr": key}}),
            Value::Null,
            json!([]),
        ];
        for thread in unaddressable {
            // The error is a fixed code: no alias, digest or message text.
            assert_eq!(
                peek(&thread, &[message("user", &key)]).err().as_deref(),
                Some("INVALID_PEEK_THREAD")
            );
        }
        let longest = "x".repeat(64);
        let addressable = [
            (json!({"id": "a"}), "a"),
            (json!({"id": "A_b-9"}), "A_b-9"),
            (json!({"id": "x".repeat(64)}), longest.as_str()),
            (json!({"id": 42}), "42"),
        ];
        for (thread, id) in addressable {
            assert_eq!(peek(&thread, &[]).unwrap()["thread_id"], id);
        }
    }

    #[test]
    fn search_ranks_by_field_weight_and_breaks_ties_by_activity() {
        let rows = [
            json!({"id": "alias", "alias": "Plan", "updated_at": "2026-01-01"}),
            json!({"id": "tags", "alias": "Roadmap", "digest": {"tags": ["planning"]}}),
            json!({"id": "tldr", "alias": "Roadmap", "digest": {"tldr": "Plans are documents"}}),
            json!({"id": "bullet", "alias": "Roadmap", "digest": {"bullets": ["Airplane schedule"]}}),
            json!({"id": "none", "alias": "Roadmap"}),
            json!({"id": "tie-old", "alias": "plan", "updated_at": "2026-02-01"}),
            json!({"id": "tie-new", "alias": "plan", "last_message_at": "2026-03-01", "updated_at": "2026-01-01"}),
            json!({"id": "tie-same", "alias": "PLAN", "updated_at": "2026-02-01"}),
        ];
        let frame = search(&rows, &request("plan")).unwrap();
        assert_eq!(frame["query"], "plan");
        assert_eq!(frame["hits"].as_array().unwrap().len(), 7);
        assert_eq!(
            frame["hits"][0],
            json!({"thread_id":"tie-new","alias":"plan","title":"plan","snippet":"","score":1.0,"updated_at":"2026-03-01"})
        );
        assert_eq!(
            frame["threads"],
            json!([
                {"id": "tie-new", "title": "plan", "updated_at": "2026-03-01", "snippet": ""},
                {"id": "tie-old", "title": "plan", "updated_at": "2026-02-01", "snippet": ""},
                {"id": "tie-same", "title": "PLAN", "updated_at": "2026-02-01", "snippet": ""},
                {"id": "alias", "title": "Plan", "updated_at": "2026-01-01", "snippet": ""},
                {"id": "tags", "title": "Roadmap", "updated_at": null, "snippet": ""},
                {"id": "tldr", "title": "Roadmap", "updated_at": null, "snippet": "Plans are documents"},
                {"id": "bullet", "title": "Roadmap", "updated_at": null, "snippet": ""},
            ])
        );

        let rows = [
            json!({"id": "both", "alias": "Release Plan"}),
            json!({"id": "tag", "alias": "plan", "digest": {"tags": ["release"]}}),
            json!({"id": "tldr", "alias": "Release notes", "digest": {"tldr": "plan"}}),
            json!({"id": "half", "alias": "release", "digest": {"tldr": "explain"}}),
        ];
        assert_eq!(
            ids(&search(&rows, &request("release plan")).unwrap()),
            ["both", "tag", "tldr", "half"]
        );
    }

    #[test]
    fn search_applies_the_limit_and_reports_truncation() {
        let rows: Vec<Value> = (0..12)
            .map(|n| json!({"id": format!("t{n:02}"), "alias": format!("plan {n}")}))
            .collect();
        // Equal scores and no timestamps keep the order of `rows`.
        let frame = search(&rows, &request("plan")).unwrap();
        assert_eq!(frame["threads"].as_array().unwrap().len(), 10);
        assert_eq!(frame["truncated"], true);
        for (limit, count, truncated) in [
            (1, 1, true),
            (11, 11, true),
            (12, 12, false),
            (20, 12, false),
        ] {
            let mut with_limit = request("plan");
            with_limit["limit"] = json!(limit);
            let frame = search(&rows, &with_limit).unwrap();
            assert_eq!(
                (ids(&frame).len(), frame["truncated"].as_bool()),
                (count, Some(truncated))
            );
        }
        let frame = search(&rows[..2], &request("plan")).unwrap();
        assert_eq!(
            (ids(&frame), frame["truncated"].as_bool()),
            (vec!["t00", "t01"], Some(false))
        );
    }

    #[test]
    fn search_normalizes_the_query_and_matches_cjk_by_containment() {
        let rows = [
            json!({"id": "alias", "alias": "发布计划"}),
            json!({"id": "tldr", "alias": "其他", "digest": {"tldr": "本周五发布"}}),
            json!({"id": "tag", "alias": "其他", "digest": {"tags": ["发布记录"]}}),
            json!({"id": "spaced", "alias": "发布 计划"}),
            json!({"id": "double", "alias": "发布  计划"}),
            json!({"id": "mixed", "alias": "发布API说明"}),
            json!({"id": "latin", "alias": "Release Plan"}),
        ];
        assert_eq!(
            ids(&search(&rows, &request("  RELEASE \n\t plan  ")).unwrap()),
            ["latin"]
        );
        assert_eq!(
            ids(&search(&rows, &request("发布")).unwrap()),
            ["alias", "spaced", "double", "mixed", "tag", "tldr"]
        );
        assert_eq!(ids(&search(&rows, &request("发布api")).unwrap()), ["mixed"]);
        // A CJK query stays one token: the text must contain it verbatim.
        assert_eq!(
            ids(&search(&rows, &request("  发布 计划  ")).unwrap()),
            ["spaced"]
        );
        assert_eq!(
            ids(&search(&rows, &request("发布  计划")).unwrap()),
            ["spaced"]
        );
        for empty in ["", "   ", "\n\t", "!!!", "かな"] {
            let frame = search(&rows, &request(empty)).unwrap();
            assert_eq!(
                (frame["threads"].clone(), frame["truncated"].clone()),
                (json!([]), json!(false)),
                "{empty:?}"
            );
        }
    }

    #[test]
    fn latin_initials_match_chinese_aliases_only() {
        let rows = [
            json!({"id": "weibo", "alias": "微博"}),
            json!({"id": "mixed", "alias": "微博 Weibo"}),
            json!({"id": "chongqing", "alias": "重庆"}),
        ];
        assert_eq!(
            ids(&search(&rows, &request("wb")).unwrap()),
            ["weibo", "mixed"]
        );
        // The model still matches only actual letters in the alias. An
        // interactive lookup also finds the literal ID before that alias.
        assert_eq!(
            ids(&search_metadata(&rows, &request("weibo")).unwrap()),
            ["mixed"]
        );
        assert_eq!(
            ids(&search(&rows, &request("weibo")).unwrap()),
            ["weibo", "mixed"]
        );
        assert_eq!(
            ids(&search(&rows, &request("微博")).unwrap()),
            ["weibo", "mixed"]
        );
        assert_eq!(pinyin_initials("微博"), "wb");
    }

    #[test]
    fn search_skips_worker_subtasks_and_rows_the_view_cannot_address() {
        let rows = [
            json!({"id": "parent", "alias": "plan", "agent_role": "orchestrator"}),
            json!({"id": "worker", "alias": "plan", "agent_role": "worker"}),
            json!({"id": "agent", "alias": "plan", "agent_role": null}),
            json!({"id": "role", "alias": "plan", "agent_role": "Worker"}),
            json!({"alias": "plan"}),
            json!({"id": "", "alias": "plan"}),
            json!({"id": "bad id", "alias": "plan"}),
            json!({"id": "x".repeat(65), "alias": "plan"}),
            json!({"id": 0, "alias": "plan"}),
            json!({"id": true, "alias": "plan"}),
            json!({"id": 7, "alias": "plan"}),
        ];
        let frame = search(&rows, &request("plan")).unwrap();
        assert_eq!(ids(&frame), ["parent", "agent", "role", "7"]);
        assert_eq!(frame["threads"][3]["title"], "plan");
        assert_eq!(frame["truncated"], false);
        let frame = search(&[], &request("plan")).unwrap();
        assert_eq!(
            frame,
            json!({"type": "thread.search_result", "id": "view", "threads": [], "hits":[],"query":"plan", "truncated": false})
        );
    }

    #[test]
    fn search_titles_fall_back_to_the_id_and_prefer_the_latest_stamp() {
        let rows = [
            json!({"id": "only-id", "digest": {"tldr": "plan"}}),
            json!({"id": "blank", "alias": "  \t ", "digest": {"tldr": "plan"}}),
            json!({"id": "created", "alias": "plan", "created_at": "2026-01-01"}),
            json!({"id": "updated", "alias": "plan", "updated_at": "2026-02-01", "created_at": "2026-01-01"}),
            json!({"id": "latest", "alias": "plan", "last_message_at": "2026-03-01", "updated_at": "2026-02-01"}),
            json!({"id": "padded", "alias": "  计划 plan  "}),
        ];
        let frame = search(&rows, &request("plan")).unwrap();
        assert_eq!(
            frame["threads"],
            json!([
                {"id": "latest", "title": "plan", "updated_at": "2026-03-01", "snippet": ""},
                {"id": "updated", "title": "plan", "updated_at": "2026-02-01", "snippet": ""},
                {"id": "created", "title": "plan", "updated_at": "2026-01-01", "snippet": ""},
                {"id": "padded", "title": "计划 plan", "updated_at": null, "snippet": ""},
                {"id": "only-id", "title": "only-id", "updated_at": null, "snippet": "plan"},
                {"id": "blank", "title": "blank", "updated_at": null, "snippet": "plan"},
            ])
        );
        let rows = [
            json!({"id": "a", "alias": "plan", "last_message_at": "", "updated_at": ""}),
            json!({"id": "b", "alias": "plan", "updated_at": 7}),
        ];
        let frame = search(&rows, &request("plan")).unwrap();
        assert_eq!(
            (
                frame["threads"][0]["updated_at"].clone(),
                frame["threads"][1]["updated_at"].clone()
            ),
            (json!(null), json!(null))
        );
    }

    #[test]
    fn search_snippets_only_the_redacted_digest_tldr() {
        let key = secret("sk-", 24);
        let rows = [
            json!({"id": "secret", "alias": "plan", "digest": {
                "tldr": format!("  password=hunter2 {key} 摘要 \n"),
                "tags": [key], "bullets": [format!("api_key=abc {key}")], "raw": "never"}}),
            json!({"id": "long", "alias": "plan", "digest": {"tldr": "要".repeat(250)}}),
            json!({"id": "none", "alias": "plan", "digest": {"tags": ["plan"], "bullets": ["plan"], "tldr": ""}}),
        ];
        let frame = search(&rows, &request("plan")).unwrap();
        let row = |id: &str| {
            frame["threads"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == id)
                .unwrap()
        };
        assert_eq!(row("secret")["snippet"], "[REDACTED] [REDACTED] 摘要");
        assert_eq!(row("long")["snippet"], "要".repeat(200));
        assert_eq!(row("none")["snippet"], "");
        assert_eq!(
            row("secret")
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["id", "title", "updated_at", "snippet"]
        );
        let text = frame.to_string();
        for absent in [&key, "hunter2", "never", "api_key"] {
            assert!(!text.contains(absent), "{absent}");
        }
    }

    #[test]
    fn search_never_reads_or_returns_a_message_body() {
        let row = json!({"id": "body", "alias": "闲聊", "title": "needle", "name": "needle", "description": "needle",
            "config_override": {"api_key": "needle"},
            "messages": [{"role": "user", "content": "needle"}],
            "digest": {"tldr": "摘要", "raw": "needle", "summary": "needle", "messages": ["needle"],
                       "body": "needle", "tags": ["无关"], "bullets": ["无关"]}});
        let rows = std::slice::from_ref(&row);
        // Only the alias, tldr, tags and bullets are searchable.
        for query in ["needle", "api", "api_key", "content", "config_override"] {
            let frame = search(rows, &request(query)).unwrap();
            assert_eq!(frame["threads"], json!([]), "{query}");
        }
        assert_eq!(ids(&search(rows, &request("摘要")).unwrap()), ["body"]);
        assert_eq!(ids(&search(rows, &request("无关")).unwrap()), ["body"]);
        let frame = search(rows, &request("闲聊")).unwrap();
        assert_eq!(
            frame["threads"],
            json!([{"id": "body", "title": "闲聊", "updated_at": null, "snippet": "摘要"}])
        );
    }

    #[test]
    fn search_rejects_requests_the_protocol_does_not_carry() {
        let rows = [json!({"id": "t", "alias": "plan"})];
        let valid = request("plan");
        assert_eq!(ids(&search(&rows, &valid).unwrap()), ["t"]);
        for (field, bad) in [
            ("type", json!("thread.list")),
            ("type", json!(null)),
            ("id", json!("")),
            ("id", json!("\u{1F431}".repeat(101))),
            ("id", json!(7)),
            ("query", json!("\u{1F431}".repeat(61))),
            ("query", json!(null)),
            ("query", json!(5)),
            ("limit", json!(0)),
            ("limit", json!(21)),
            ("limit", json!(-1)),
            ("limit", json!(1.5)),
            ("limit", json!(true)),
            ("limit", json!("5")),
            ("limit", json!(null)),
        ] {
            let mut invalid = valid.clone();
            invalid[field] = bad;
            assert_eq!(
                search(&rows, &invalid).err().as_deref(),
                Some("INVALID_SEARCH_REQUEST"),
                "{field}"
            );
        }
        for invalid in [
            json!({"type": "thread.search", "id": "view"}),
            json!({"type": "thread.search", "query": "plan"}),
            json!({"id": "view", "query": "plan"}),
            json!({"type": "thread.search", "id": "view", "query": "plan", "thread_id": "t"}),
            json!({"type": "thread.search", "id": "view", "query": "plan", "limit": 10, "extra": 1}),
            Value::Null,
            json!([]),
            json!("thread.search"),
        ] {
            // A fixed code, never a value from the request.
            assert_eq!(
                search(&rows, &invalid).unwrap_err(),
                "INVALID_SEARCH_REQUEST"
            );
        }
        // The limits are inclusive.
        let mut boundary = request("plan");
        boundary["id"] = json!("\u{1F431}".repeat(100));
        assert_eq!(
            search(&rows, &boundary).unwrap()["id"],
            "\u{1F431}".repeat(100)
        );
        boundary["query"] = json!("\u{1F431}".repeat(60));
        assert_eq!(search(&rows, &boundary).unwrap()["threads"], json!([]));
    }
}
