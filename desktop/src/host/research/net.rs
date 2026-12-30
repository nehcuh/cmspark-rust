//! Anonymous public document retrieval with per-hop anti-SSRF redirects,
//! bounded gzip/deflate decompression, GBK/GB18030/UTF-8 charset decoding,
//! and strict separation between execution URLs and redacted display URLs.
use crate::{
    inference,
    transport::{self, TlsTarget},
};
use flate2::bufread::{DeflateDecoder, MultiGzDecoder, ZlibDecoder};
use http_body_util::{BodyExt, LengthLimitError, Limited};
use hyper::{
    StatusCode,
    header::{CONTENT_ENCODING, CONTENT_TYPE, LOCATION},
};
use std::{
    io::Read,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use url::Url;

const DDG_HOST: &str = "html.duckduckgo.com";
const BING_HOST: &str = "www.bing.com";
const MAX_REDIRECTS: usize = 5;
const HOP_TIMEOUT: Duration = Duration::from_secs(12);
pub(super) const READ_TIMEOUT: &str = "读取公开网页超时";
const MAX_COMPRESSED_BYTES: usize = 1536 * 1024; // 1.5 MiB
const MAX_DECOMPRESSED_BYTES: usize = 2 * 1024 * 1024; // 2 MiB
const MAX_UTF8_BYTES: usize = 2560 * 1024; // 2.5 MiB
const MAX_INFLATE_RATIO: usize = 50;
const RATIO_GUARD_MIN_BYTES: usize = 64 * 1024;
const RATIO_GUARD_FLOOR: usize = 128 * 1024;
const MAX_QUERY_BYTES: usize = 512;
const FAILED: &str = "公开网页暂时无法读取";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum SearchProvider {
    DuckDuckGo,
    Bing,
}

impl SearchProvider {
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duckduckgo",
            Self::Bing => "bing",
        }
    }

    pub(crate) fn from_id(raw: &str) -> Option<Self> {
        match raw {
            "duckduckgo" => Some(Self::DuckDuckGo),
            "bing" => Some(Self::Bing),
            _ => None,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Bing => "Bing",
        }
    }

    fn owns_host(self, host: &str) -> bool {
        match self {
            Self::DuckDuckGo => host == "duckduckgo.com" || host.ends_with(".duckduckgo.com"),
            Self::Bing => host == "bing.com" || host.ends_with(".bing.com"),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct FetchedPage {
    pub(crate) html: String,
    pub(crate) final_page: Page,
    pub(crate) fetched_at: chrono::DateTime<chrono::FixedOffset>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Page {
    host: String,
    path: String,
    search_provider: Option<SearchProvider>,
}

fn sensitive_query_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "token"
            | "access_token"
            | "id_token"
            | "refresh_token"
            | "api_key"
            | "apikey"
            | "key"
            | "secret"
            | "auth"
            | "authorization"
            | "password"
            | "passwd"
            | "pwd"
            | "session"
            | "sessionid"
            | "sid"
            | "cookie"
            | "sig"
            | "signature"
            | "jwt"
            | "code"
            | "ticket"
            | "credential"
            | "bearer"
            | "oauth"
            | "x-amz-signature"
            | "x-amz-credential"
            | "x-amz-security-token"
    ) || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("passwd")
        || lower.contains("password")
        || lower.contains("apikey")
        || lower.contains("api_key")
}

fn valid_public_host(host: &str) -> bool {
    if host.is_empty()
        || host.len() > 253
        || host.contains(':')
        || !host.contains('.')
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.split('.').any(|part| part.starts_with("xn--"))
    {
        return false;
    }
    let Some(tld) = host.rsplit('.').next() else {
        return false;
    };
    if matches!(
        tld,
        "internal" | "test" | "onion" | "invalid" | "home" | "lan" | "arpa" | "example"
    ) || !tld.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Mirror ECMAScript `encodeURI(s).replace(/%25/g, "%")` (exact `marked` `cleanUrl`
/// behavior — `R60-F04`) so Rust HTTP fetch paths, redacted display URLs, explicit
/// footer Markdown links, and simulated HTML5 validation all agree across the full
/// RFC 3986 / WHATWG path character set (including `|`, `^`, `[`, `]`, `{`, `}`, `` ` ``).
pub(super) fn encode_uri_preserving_percent(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b';' | b','
                    | b'/'
                    | b'?'
                    | b':'
                    | b'@'
                    | b'&'
                    | b'='
                    | b'+'
                    | b'$'
                    | b'-'
                    | b'_'
                    | b'.'
                    | b'!'
                    | b'~'
                    | b'*'
                    | b'\''
                    | b'('
                    | b')'
                    | b'#'
                    | b'%'
            );
        if keep {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

fn validate_path_and_query(raw: &str, url: &Url, allow_search_query: bool) -> Option<String> {
    if raw.len() > 2048 || raw.chars().any(char::is_control) {
        return None;
    }
    if url.scheme() != "https"
        || url.port().is_some()
        || url.password().is_some()
        || !url.username().is_empty()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path();
    if !path.starts_with('/') || path.contains("//") {
        return None;
    }
    // Check raw path segment boundaries before normalization so `..`, `%2f`, `%5c`
    // cannot slip through URL parsing.
    let raw_after_scheme = raw.strip_prefix("https://")?;
    let raw_path_and_query = raw_after_scheme
        .split_once('/')
        .map(|(_, rest)| rest)
        .unwrap_or("");
    let raw_path = raw_path_and_query
        .split_once('?')
        .map(|(p, _)| p)
        .unwrap_or(raw_path_and_query);
    if raw_path.contains("//")
        || raw_path.contains('\\')
        || raw_path.to_ascii_lowercase().contains("%2f")
        || raw_path.to_ascii_lowercase().contains("%5c")
        || raw_path.to_ascii_lowercase().contains("%2e")
        || raw_path.split('/').any(|seg| matches!(seg, "." | ".."))
    {
        return None;
    }
    if path.split('/').any(|seg| matches!(seg, "." | "..")) {
        return None;
    }
    let path = encode_uri_preserving_percent(path);
    match url.query() {
        None => Some(path),
        Some(q) => {
            if !allow_search_query {
                if q.len() > MAX_QUERY_BYTES || q.contains("://") || q.chars().any(char::is_control)
                {
                    return None;
                }
                for (k, v) in url.query_pairs() {
                    if sensitive_query_key(&k)
                        || v.contains("://")
                        || crate::store::host_search::redact(&v).1 > 0
                    {
                        return None;
                    }
                }
            } else if q.len() > 1024 || q.chars().any(char::is_control) {
                return None;
            }
            Some(format!("{path}?{q}"))
        }
    }
}

fn looks_like_high_entropy_alpha(seg: &str) -> bool {
    if seg.len() < 16 || !seg.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    let mut vowels = 0usize;
    let mut cur_cons = 0usize;
    let mut max_cons = 0usize;
    let mut counts = [0usize; 26];
    for raw in seg.bytes() {
        let b = raw.to_ascii_lowercase();
        counts[(b - b'a') as usize] += 1;
        if matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'y') {
            vowels += 1;
            cur_cons = 0;
        } else {
            cur_cons += 1;
            max_cons = max_cons.max(cur_cons);
        }
    }
    let len_f = seg.len() as f64;
    let vowel_ratio = (vowels as f64) / len_f;
    let entropy: f64 = counts
        .iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = (c as f64) / len_f;
            -p * p.log2()
        })
        .sum();
    max_cons >= 5 || vowel_ratio < 0.22 || (seg.len() >= 20 && entropy >= 3.65)
}

fn looks_like_single_high_entropy_token(seg: &str) -> bool {
    if seg.is_empty() {
        return false;
    }
    let digits = seg.bytes().filter(u8::is_ascii_digit).count();
    if digits >= 10 {
        return true;
    }
    if crate::store::host_search::redact(seg).1 > 0 {
        return true;
    }
    // UUID or >= 16-char pure hex identifier.
    let hex_chars = seg.bytes().filter(u8::is_ascii_hexdigit).count();
    if seg.len() >= 16 && hex_chars == seg.len() {
        return true;
    }
    if seg.len() == 36
        && seg.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        && seg.matches('-').count() == 4
    {
        return true;
    }
    // Opaque base64url / random mixed-case / mixed-alphanumeric tokens (e.g. 22-char
    // invite/session/share IDs like `AzP7gVq_rD9Tw2KfM1hW2A`), while preserving normal
    // human kebab-case slugs like `rust-programming-language` or `article-2026`.
    if seg.len() >= 16 {
        let has_upper = seg.bytes().any(|b| b.is_ascii_uppercase());
        let has_lower = seg.bytes().any(|b| b.is_ascii_lowercase());
        let has_digit = digits > 0;
        let has_alpha = has_upper || has_lower;
        let has_base64_sep = seg.contains('_') || seg.contains('-');
        let hyphen_words = seg.matches('-').count() >= 1
            && seg.split('-').all(|w| {
                !w.is_empty()
                    && w.len() <= 16
                    && (w.bytes().all(|b| b.is_ascii_lowercase())
                        || (w.len() <= 4 && w.bytes().all(|b| b.is_ascii_digit())))
            });
        if !hyphen_words {
            if has_upper && has_lower && has_digit {
                return true;
            }
            let case_switches = seg
                .as_bytes()
                .windows(2)
                .filter(|w| {
                    (w[0].is_ascii_uppercase() && w[1].is_ascii_lowercase())
                        || (w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase())
                })
                .count();
            if has_upper && has_lower && (case_switches >= 4 || (has_base64_sep && seg.len() >= 20))
            {
                return true;
            }
            if seg.len() >= 20 && has_alpha && has_digit {
                return true;
            }
            // Long opaque single-case alphabetic tokens (both lowercase like
            // `/invite/qvrkzmnbxwplstgyhjfduacn` AND uppercase like
            // `/invite/QVRKZMNBXWPLSTGYHJFDUACN` — R3-P1-07).
            if looks_like_high_entropy_alpha(seg) {
                return true;
            }
        }
    }
    false
}

fn looks_like_high_entropy_token(seg: &str) -> bool {
    if looks_like_single_high_entropy_token(seg) {
        return true;
    }
    // Also inspect sub-tokens separated by `.`, `_`, or `-` (e.g. `qvrkzmnbxwplstgyhjfduacn.pdf`,
    // `QVRKZMNBXWPLSTGYHJFDUACN_`, `report-qvrkzmnbxwplstgyhjfduacn.pdf`,
    // `tok_0123456789abcdef.pdf` — `R57-P1-09`, `R58-P1-08`) so file extensions, underscore
    // suffixes, or hyphenated prefixes cannot mask an opaque single-case/hex/UUID token while
    // preserving ordinary human slugs (`rust-programming-language.html`).
    if seg.contains(['.', '_', '-']) {
        for sub in seg.split(['.', '_']) {
            if sub.len() >= 16 && looks_like_single_high_entropy_token(sub) {
                return true;
            }
            if sub.contains('-') {
                for part in sub.split('-') {
                    if part.len() >= 16 && looks_like_single_high_entropy_token(part) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub(crate) fn redact_display_path(path_and_query: &str) -> String {
    let path = path_and_query
        .split_once('?')
        .map(|(p, _)| p)
        .unwrap_or(path_and_query);
    let path = path.split_once('#').map(|(p, _)| p).unwrap_or(path);
    let mut out = String::with_capacity(path.len());
    for (idx, seg) in path.split('/').enumerate() {
        if idx > 0 {
            out.push('/');
        }
        if seg == "[redacted]" || looks_like_high_entropy_token(seg) {
            out.push_str("[redacted]");
        } else {
            out.push_str(&encode_uri_preserving_percent(seg));
        }
    }
    if out.is_empty() { "/".to_owned() } else { out }
}

/// Count CommonMark line endings (`\r\n`, `\n`, or standalone `\r`) in `s`.
fn count_line_endings(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut count = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            count += 1;
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
        } else if bytes[i] == b'\n' {
            count += 1;
            i += 1;
        } else {
            i += 1;
        }
    }
    count
}

#[derive(Default)]
struct LineOpeners {
    paren: usize,
    brack: usize,
    fw_paren: usize,
    fw_brack: usize,
    fw_angle: usize,
    dquote: usize,
    squote: usize,
    cquote: usize,
    wcquote: usize,
}

impl LineOpeners {
    fn push(&mut self, ch: char) {
        match ch {
            '\n' | '\r' => *self = Self::default(),
            '(' => self.paren += 1,
            ')' => self.paren = self.paren.saturating_sub(1),
            '[' => self.brack += 1,
            ']' => self.brack = self.brack.saturating_sub(1),
            '（' => self.fw_paren += 1,
            '）' => self.fw_paren = self.fw_paren.saturating_sub(1),
            '【' => self.fw_brack += 1,
            '】' => self.fw_brack = self.fw_brack.saturating_sub(1),
            '《' => self.fw_angle += 1,
            '》' => self.fw_angle = self.fw_angle.saturating_sub(1),
            '“' => self.dquote += 1,
            '”' => self.dquote = self.dquote.saturating_sub(1),
            '‘' => self.squote += 1,
            '’' => self.squote = self.squote.saturating_sub(1),
            '「' => self.cquote += 1,
            '」' => self.cquote = self.cquote.saturating_sub(1),
            '『' => self.wcquote += 1,
            '』' => self.wcquote = self.wcquote.saturating_sub(1),
            _ => {}
        }
    }
}

/// Stage 1: Pure URL boundary recognition separated from query/fragment removal
/// (`R13-P1-07`). Respects explicit wrappers (`<...>`, Markdown `](...)`, quotes,
/// backticks, balanced parens/brackets/CJK wrappers) and never allows ordinary
/// CJK/ASCII prose containing `&` (e.g. `AT&T`) after a clause boundary to be
/// swallowed into a preceding bare URL. Strictly O(n) and budget-interruptible
/// even on single pathological 40 KB+ URLs (`R53-P1-04`).
#[cfg(test)]
pub(crate) static URL_SCAN_STEPS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
pub(super) static MD_TITLE_LOOKUPS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[inline]
fn bump_url_scan_steps(n: usize) {
    #[cfg(test)]
    URL_SCAN_STEPS.fetch_add(n, Ordering::Relaxed);
    #[cfg(not(test))]
    let _ = n;
}

/// Whole-input O(n) precomputed index for CommonMark link titles (`"..."`, `'...'`, `(...)`),
/// O(1) inline link destination boundaries (`<...>` and balanced-paren non-`<` destinations),
/// and paragraph-local closing parentheses (`R58-P1-06`, `R60-F02`, `R60-F06`). Built lazily
/// at most ONCE per input string, guaranteeing strict O(1) queries across arbitrarily many
/// incomplete Markdown links on a single line.
pub(super) struct MdTitleIndex {
    next_blank: Vec<usize>,
    next_dquote: Vec<usize>,
    next_squote: Vec<usize>,
    next_raw_squote: Vec<usize>,
    next_url_hard_stop: Vec<usize>,
    next_query_delim: Vec<usize>,
    next_rparen: Vec<usize>,
    next_non_ws: Vec<usize>,
    nl_prefix: Vec<usize>,
    md_dest_end: Vec<usize>,
    angle_dest_end: Vec<usize>,
}

impl MdTitleIndex {
    pub(super) fn build(
        text: &str,
        cancel: Option<&AtomicBool>,
        deadline: Option<Instant>,
    ) -> crate::Result<Self> {
        let bytes = text.as_bytes();
        let len = bytes.len();
        let check_budget = |step: usize| -> crate::Result<()> {
            if step.is_multiple_of(8192) {
                if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                    return Err(inference::CANCELLED.into());
                }
                if deadline.is_some_and(|d| Instant::now() >= d) {
                    return Err(crate::inference::WALL_CLOCK_EXCEEDED.into());
                }
            }
            Ok(())
        };
        let mut nl_prefix = vec![0usize; len + 1];
        let mut unescaped_kind = vec![0u8; len];
        let mut blank_at = vec![0u8; len];
        let mut nl_count = 0usize;
        let mut escaped = false;
        let mut i = 0usize;
        while i < len {
            bump_url_scan_steps(1);
            check_budget(i)?;
            nl_prefix[i] = nl_count;
            let b = bytes[i];
            if b == b'\r' || b == b'\n' {
                escaped = false;
                let next_i = if b == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                    nl_prefix[i + 1] = nl_count;
                    i + 2
                } else {
                    i + 1
                };
                nl_count += 1;
                // Check if another line ending follows after optional horizontal spaces/tabs.
                let mut probe = next_i;
                while probe < len && matches!(bytes[probe], b' ' | b'\t') {
                    probe += 1;
                }
                if probe < len && matches!(bytes[probe], b'\r' | b'\n') {
                    blank_at[i] = 1;
                }
                i = next_i;
                continue;
            }
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                unescaped_kind[i] = 1;
            } else if b == b'\'' {
                unescaped_kind[i] = 2;
            } else if b == b')' {
                unescaped_kind[i] = 3;
            }
            i += 1;
        }
        nl_prefix[len] = nl_count;

        let mut next_blank = vec![len; len + 1];
        let mut next_dquote = vec![len; len + 1];
        let mut next_squote = vec![len; len + 1];
        let mut next_raw_squote = vec![len; len + 1];
        let mut next_url_hard_stop = vec![len; len + 1];
        let mut next_query_delim = vec![len; len + 1];
        let mut next_rparen = vec![len; len + 1];
        let mut next_non_ws = vec![len; len + 1];
        let mut angle_dest_end = vec![usize::MAX; len + 1];
        let mut hard_stop_at = vec![0u8; len];
        for (step, (idx, ch)) in text.char_indices().enumerate() {
            bump_url_scan_steps(1);
            check_budget(step)?;
            if ch.is_whitespace()
                || ch.is_control()
                || matches!(ch, '"' | '<' | '>' | '{' | '}' | '`')
            {
                hard_stop_at[idx] = 1;
            }
        }
        let mut cur_blank = len;
        let mut cur_dq = len;
        let mut cur_sq = len;
        let mut cur_raw_sq = len;
        let mut cur_hard_stop = len;
        let mut cur_query_delim = len;
        let mut cur_rp = len;
        let mut cur_non_ws = len;
        for idx in (0..len).rev() {
            bump_url_scan_steps(1);
            check_budget(len - idx)?;
            if blank_at[idx] != 0 {
                cur_blank = idx;
            }
            if hard_stop_at[idx] != 0 {
                cur_hard_stop = idx;
            }
            match unescaped_kind[idx] {
                1 => cur_dq = idx,
                2 => cur_sq = idx,
                3 => cur_rp = idx,
                _ => {}
            }
            let b = bytes[idx];
            if b == b'\'' {
                cur_raw_sq = idx;
            }
            if matches!(b, b'&' | b'#' | b'=' | b'+')
                || (b == b'%'
                    && idx + 2 < len
                    && bytes[idx + 1].is_ascii_hexdigit()
                    && bytes[idx + 2].is_ascii_hexdigit())
            {
                cur_query_delim = idx;
            }
            if !matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                cur_non_ws = idx;
            }
            angle_dest_end[idx] = if b == b'\\' {
                if idx + 1 < len && !matches!(bytes[idx + 1], b'\r' | b'\n') {
                    angle_dest_end[idx + 2]
                } else {
                    usize::MAX
                }
            } else if b == b'>' {
                idx
            } else if matches!(b, b'<' | b'\r' | b'\n') {
                usize::MAX
            } else {
                angle_dest_end[idx + 1]
            };
            next_blank[idx] = cur_blank;
            next_dquote[idx] = cur_dq;
            next_squote[idx] = cur_sq;
            next_raw_squote[idx] = cur_raw_sq;
            next_url_hard_stop[idx] = cur_hard_stop;
            next_query_delim[idx] = cur_query_delim;
            next_rparen[idx] = cur_rp;
            next_non_ws[idx] = cur_non_ws;
        }
        // Strict O(n) precomputation of non-`<` CommonMark inline link destination ends
        // across every non-whitespace/non-control token via paren-stack + single backward DP
        // (`R60-F02`), eliminating quadratic overlapping scans on `"[x](".repeat(2*n) + ")".repeat(n)`.
        let mut md_dest_end = vec![usize::MAX; len + 1];
        {
            let mut items: Vec<(usize, u8)> = Vec::new();
            let mut paren_stack: Vec<usize> = Vec::new();
            let mut match_close: Vec<usize> = Vec::new();
            let mut dp: Vec<usize> = Vec::new();
            let mut t_start = 0usize;
            while t_start < len {
                bump_url_scan_steps(1);
                check_budget(t_start)?;
                if bytes[t_start] <= 0x20 || bytes[t_start] == 0x7f {
                    t_start += 1;
                    continue;
                }
                let mut t_end = t_start;
                while t_end < len && bytes[t_end] > 0x20 && bytes[t_end] != 0x7f {
                    t_end += 1;
                }
                items.clear();
                let mut p = t_start;
                while p < t_end {
                    bump_url_scan_steps(1);
                    check_budget(p)?;
                    let b = bytes[p];
                    if b == b'\\' && p + 1 < t_end && bytes[p + 1].is_ascii_punctuation() {
                        items.push((p, 0));
                        p += 2;
                    } else if b == b'(' {
                        items.push((p, 1));
                        p += 1;
                    } else if b == b')' {
                        items.push((p, 2));
                        p += 1;
                    } else {
                        items.push((p, 0));
                        p += 1;
                    }
                }
                let m = items.len();
                paren_stack.clear();
                match_close.clear();
                match_close.resize(m, usize::MAX);
                for (k, &(_, kind)) in items.iter().enumerate() {
                    if kind == 1 {
                        paren_stack.push(k);
                    } else if kind == 2
                        && let Some(open_k) = paren_stack.pop()
                    {
                        match_close[open_k] = k;
                    }
                }
                dp.clear();
                dp.resize(m + 1, t_end);
                for k in (0..m).rev() {
                    let (pos, kind) = items[k];
                    dp[k] = match kind {
                        2 => pos,
                        1 => {
                            let c = match_close[k];
                            if c != usize::MAX {
                                dp[c + 1]
                            } else {
                                usize::MAX
                            }
                        }
                        _ => dp[k + 1],
                    };
                    md_dest_end[pos] = dp[k];
                }
                t_start = t_end;
            }
        }
        Ok(Self {
            next_blank,
            next_dquote,
            next_squote,
            next_raw_squote,
            next_url_hard_stop,
            next_query_delim,
            next_rparen,
            next_non_ws,
            nl_prefix,
            md_dest_end,
            angle_dest_end,
        })
    }

    /// Strict O(1) check whether a CommonMark link title opening at `open_abs` (`"`, `'`, or `(`)
    /// closes cleanly before any blank line and is followed by optional whitespace (at most 1 line
    /// ending) and `)`. Returns the byte offset immediately after the closing `)` when valid.
    pub(super) fn title_close_end(&self, text: &str, open_abs: usize) -> Option<usize> {
        #[cfg(test)]
        MD_TITLE_LOOKUPS.fetch_add(1, Ordering::Relaxed);
        let bytes = text.as_bytes();
        let len = bytes.len();
        let close_arr = match bytes.get(open_abs).copied() {
            Some(b'"') => &self.next_dquote,
            Some(b'\'') => &self.next_squote,
            Some(b'(') => &self.next_rparen,
            _ => return None,
        };
        let body_start = open_abs + 1;
        if body_start >= len {
            return None;
        }
        let close_pos = close_arr[body_start];
        if close_pos >= len || close_pos >= self.next_blank[body_start] {
            return None;
        }
        let after_close = close_pos + 1;
        let non_ws = self.next_non_ws[after_close];
        let gap_nls = self.nl_prefix[non_ws] - self.nl_prefix[after_close];
        if gap_nls <= 1 && non_ws < len && bytes[non_ws] == b')' {
            Some(non_ws + 1)
        } else {
            None
        }
    }

    pub(super) fn has_rparen_in_para(&self, pos: usize) -> bool {
        let len = self.next_rparen.len().saturating_sub(1);
        pos < len && self.next_rparen[pos] < self.next_blank[pos]
    }

    pub(super) fn next_non_ws_pos(&self, pos: usize) -> usize {
        let len = self.next_non_ws.len().saturating_sub(1);
        self.next_non_ws.get(pos).copied().unwrap_or(len)
    }

    pub(super) fn line_endings_between(&self, start: usize, end: usize) -> usize {
        let len = self.nl_prefix.len().saturating_sub(1);
        let s = start.min(len);
        let e = end.min(len);
        self.nl_prefix[e].saturating_sub(self.nl_prefix[s])
    }

    /// Strict O(1) lookup of a balanced non-`<` CommonMark link destination end (`R60-F02`).
    pub(super) fn md_dest_end(&self, pos: usize) -> Option<usize> {
        let end = *self.md_dest_end.get(pos)?;
        (end != usize::MAX).then_some(end)
    }

    /// Strict O(1) lookup of the closing `>` for a `<...>` CommonMark link destination (`R60-F02`).
    pub(super) fn angle_dest_end(&self, open_angle_abs: usize) -> Option<usize> {
        let close = *self.angle_dest_end.get(open_angle_abs + 1)?;
        (close != usize::MAX).then_some(close)
    }

    /// Strict O(1) check whether another single quote `'` appears before any URL
    /// hard-stop (`whitespace`, control, `"`, `<`, `>`, `{`, `}`, `` ` ``) (`R59-P1-06`).
    pub(super) fn has_raw_squote_before_hard_stop(&self, pos: usize) -> bool {
        let len = self.next_raw_squote.len().saturating_sub(1);
        pos < len && self.next_raw_squote[pos] < self.next_url_hard_stop[pos]
    }

    /// Strict O(1) check whether a URL query/fragment delimiter (`&`, `#`, `=`, `+`, `%XX`)
    /// appears before any URL hard-stop (`R60-F06`).
    pub(super) fn has_query_delim_before_hard_stop(&self, pos: usize) -> bool {
        let len = self.next_query_delim.len().saturating_sub(1);
        pos < len && self.next_query_delim[pos] < self.next_url_hard_stop[pos]
    }

    /// Strict O(1) check whether the input ends before any URL hard-stop (truncated suffix).
    pub(super) fn reaches_eof_without_hard_stop(&self, pos: usize) -> bool {
        let len = self.next_url_hard_stop.len().saturating_sub(1);
        pos < len && self.next_url_hard_stop[pos] == len
    }
}

fn find_embedded_url_end(
    text: &str,
    start: usize,
    slen: usize,
    openers: &LineOpeners,
    md_title_index: &mut Option<MdTitleIndex>,
    cancel: Option<&AtomicBool>,
    deadline: Option<Instant>,
) -> crate::Result<usize> {
    let check_budget = || -> crate::Result<()> {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(inference::CANCELLED.into());
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(crate::inference::WALL_CLOCK_EXCEEDED.into());
        }
        Ok(())
    };
    check_budget()?;
    let prev_char = text[..start].chars().next_back();
    let opened_by_single_quote = prev_char == Some('\'');
    // Any quote immediately opening the URL (`'`, `"`, `“`, `‘`, `「`, `『`) insulates
    // unmatched internal `)`/`]` query characters from an outer enclosing `(`/`[` wrapper
    // (`("https://news.example.org/post?q=O'Reilly),books&ref=abc#frag")` — `R72-P1-03`).
    let opened_by_quote = opened_by_single_quote
        || prev_char.is_some_and(|c| matches!(c, '"' | '“' | '‘' | '「' | '『'));
    let opened_by_angle = prev_char == Some('<');
    let opened_by_backtick = prev_char == Some('`');
    // Allow optional CommonMark whitespace (spaces, tabs, and at most one line ending — never a
    // blank line) between `](` and the destination (`R20-P1-06`, `R21-P1-05`).
    let opened_by_markdown_link = {
        let before = &text[..start];
        let trimmed = before.trim_end_matches([' ', '\t', '\r', '\n']);
        let gap = &before[trimmed.len()..];
        count_line_endings(gap) <= 1 && trimmed.ends_with("](")
    };
    let tail = &text[start + slen..];
    let mut closer_cache_until = 0usize;
    let mut closer_cache_result = false;
    // Strict O(tail.len()) epoch-memoized Markdown link-destination closer (`R54-P1-04`,
    // `R56-P1-04`): every unmatched `)` increments `md_epoch`, and since the prior scan
    // already stopped AT that unmatched `)` (`depth == 0`), each new epoch scans a strictly
    // disjoint suffix `[after_rel .. stop_rel]` -> total visits across all epochs <= `tail.len()`!
    let mut md_cache: Option<(usize, usize, bool)> = None;
    let scan_md_closer = |scan_from: usize,
                          init_depth: usize,
                          md_title_index: &mut Option<MdTitleIndex>|
     -> crate::Result<(usize, bool)> {
        let slice = &tail[scan_from..];
        let mut depth = init_depth;
        for (step, (idx, ch)) in slice.char_indices().enumerate() {
            bump_url_scan_steps(1);
            if step.is_multiple_of(4096) {
                check_budget()?;
            }
            if matches!(ch, ' ' | '\t' | '\r' | '\n') && depth == 0 {
                let tail_all = &slice[idx..];
                let rest = tail_all.trim_start_matches([' ', '\t', '\r', '\n']);
                let ws_gap = &tail_all[..tail_all.len() - rest.len()];
                if count_line_endings(ws_gap) > 1 {
                    return Ok((scan_from + idx, false));
                }
                if rest.starts_with(')') {
                    return Ok((scan_from + idx, true));
                }
                if matches!(rest.as_bytes().first().copied(), Some(b'"' | b'\'' | b'(')) {
                    let open_abs = start + slen + scan_from + idx + (tail_all.len() - rest.len());
                    if md_title_index.is_none() {
                        *md_title_index = Some(MdTitleIndex::build(text, cancel, deadline)?);
                    }
                    let matched = md_title_index
                        .as_ref()
                        .unwrap()
                        .title_close_end(text, open_abs)
                        .is_some();
                    return Ok((scan_from + idx, matched));
                }
                return Ok((scan_from + idx, false));
            }
            if ch.is_whitespace()
                || ch.is_control()
                || matches!(ch, '"' | '<' | '>' | '{' | '}' | '`')
                || slice[idx..]
                    .get(..7)
                    .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
                || slice[idx..]
                    .get(..8)
                    .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
            {
                return Ok((scan_from + idx, false));
            }
            if ch == '(' {
                depth += 1;
            } else if ch == ')' {
                if depth == 0 {
                    return Ok((scan_from + idx, true));
                }
                depth -= 1;
            }
        }
        Ok((tail.len(), false))
    };
    let mut has_explicit_closer_ahead = |after_rel: usize,
                                         open_parens: usize,
                                         md_epoch: usize,
                                         md_title_index: &mut Option<MdTitleIndex>|
     -> crate::Result<bool> {
        if !opened_by_angle && !opened_by_markdown_link && !opened_by_backtick {
            return Ok(false);
        }
        if opened_by_markdown_link {
            if let Some((cached_epoch, stop_rel, matched)) = md_cache
                && cached_epoch == md_epoch
                && after_rel <= stop_rel
            {
                return Ok(matched);
            }
            let (stop_rel, matched) = scan_md_closer(after_rel, open_parens, md_title_index)?;
            md_cache = Some((md_epoch, stop_rel, matched));
            return Ok(matched);
        }
        if after_rel < closer_cache_until {
            return Ok(closer_cache_result);
        }
        let after = &tail[after_rel..];
        let mut result = false;
        let mut cache_until = tail.len();
        if opened_by_angle {
            for (step, (idx, ch)) in after.char_indices().enumerate() {
                bump_url_scan_steps(1);
                if step.is_multiple_of(4096) {
                    check_budget()?;
                }
                if ch == '>' {
                    result = true;
                    cache_until = after_rel + idx;
                    break;
                }
                if ch.is_whitespace()
                    || ch.is_control()
                    || ch == '<'
                    || after[idx..]
                        .get(..7)
                        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
                    || after[idx..]
                        .get(..8)
                        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
                {
                    cache_until = after_rel + idx;
                    break;
                }
            }
        } else if opened_by_backtick {
            for (step, (idx, ch)) in after.char_indices().enumerate() {
                bump_url_scan_steps(1);
                if step.is_multiple_of(4096) {
                    check_budget()?;
                }
                if ch == '`' {
                    result = true;
                    cache_until = after_rel + idx;
                    break;
                }
                if ch.is_whitespace()
                    || ch.is_control()
                    || after[idx..]
                        .get(..7)
                        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
                    || after[idx..]
                        .get(..8)
                        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
                {
                    cache_until = after_rel + idx;
                    break;
                }
            }
        }
        closer_cache_until = cache_until;
        closer_cache_result = result;
        Ok(result)
    };
    let enclosed_paren = opened_by_markdown_link || openers.paren > 0;
    let enclosed_brack = openers.brack > 0;
    let enclosed_fw_paren = openers.fw_paren > 0;
    let enclosed_fw_brack = openers.fw_brack > 0;
    let enclosed_fw_angle = openers.fw_angle > 0;
    let enclosed_dquote = openers.dquote > 0;
    let enclosed_squote = openers.squote > 0;
    let enclosed_cquote = openers.cquote > 0;
    let enclosed_wcquote = openers.wcquote > 0;

    let is_hard_stop = |ch: char| {
        ch.is_whitespace() || ch.is_control() || matches!(ch, '"' | '<' | '>' | '{' | '}' | '`')
    };
    let starts_new_url = |s: &str| {
        s.get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
            || s.get(..8)
                .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    };
    let is_cjk_sentence_end = |ch: char| matches!(ch, '。' | '；' | '！' | '？');
    let has_immediate_url_continuation = |after: &str| -> bool {
        let mut chars = after.chars();
        match chars.next() {
            Some('/' | '?' | '#' | '&') => true,
            Some(';') => chars
                .next()
                .is_some_and(|c| !c.is_whitespace() && !c.is_control()),
            Some('.') => chars.next().is_some_and(|c| c.is_ascii_alphanumeric()),
            _ => false,
        }
    };
    let starts_wrapped_url = |s: &str| -> bool {
        starts_new_url(s)
            || s.chars()
                .next()
                .filter(|c| matches!(c, '(' | '[' | '\'' | '"' | ',' | ';' | ':'))
                .is_some_and(|c| {
                    let rest = &s[c.len_utf8()..];
                    starts_new_url(rest)
                        || rest
                            .chars()
                            .next()
                            .filter(|c2| matches!(c2, '\'' | '"' | '(' | '['))
                            .is_some_and(|c2| starts_new_url(&rest[c2.len_utf8()..]))
                })
    };
    let is_unambiguous_query_char = |c: char| -> bool {
        c.is_alphanumeric()
            || matches!(
                c,
                '_' | '-' | '~' | '%' | '+' | '&' | '#' | '=' | '/' | '?' | '$' | '@' | '*'
            )
    };
    let mut qcont_cache_until = 0usize;
    let mut qcont_cache_result = false;
    let mut after_continues_query_token = |after_rel: usize| -> crate::Result<bool> {
        let after = &tail[after_rel..];
        if starts_wrapped_url(after) {
            return Ok(false);
        }
        let Some(first) = after.chars().next() else {
            return Ok(false);
        };
        if is_unambiguous_query_char(first) {
            return Ok(true);
        }
        if !matches!(
            first,
            ',' | ';' | ':' | '.' | '!' | '\'' | '(' | '[' | ')' | ']'
        ) {
            return Ok(false);
        }
        if after_rel < qcont_cache_until {
            return Ok(qcont_cache_result);
        }
        let mut hit = false;
        let mut scanned_end = tail.len();
        for (step, (idx, ch)) in after.char_indices().enumerate() {
            bump_url_scan_steps(1);
            if step.is_multiple_of(4096) {
                check_budget()?;
            }
            if starts_wrapped_url(&after[idx..]) {
                scanned_end = after_rel + idx;
                break;
            }
            if is_unambiguous_query_char(ch) {
                hit = true;
                scanned_end = after_rel + idx;
                break;
            }
            if !matches!(
                ch,
                ',' | ';' | ':' | '.' | '!' | '\'' | '(' | '[' | ')' | ']'
            ) {
                scanned_end = after_rel + idx;
                break;
            }
        }
        qcont_cache_until = scanned_end;
        qcont_cache_result = hit;
        Ok(hit)
    };
    // In the path phase (before `?`/`#`), allow continuing across an unmatched
    // delimiter/comma only if the same uninterrupted token reaches `?` or `#`
    // without hitting CJK sentence-ending punctuation or another URL.
    // Monotone memoization ensures O(n) total work across the entire URL (`R53-P1-04`).
    let mut qf_cache_until = 0usize;
    let mut qf_cache_result = false;
    let mut path_reaches_qf = |after_rel: usize| -> crate::Result<bool> {
        if after_rel < qf_cache_until {
            return Ok(qf_cache_result);
        }
        let after = &tail[after_rel..];
        let mut hit = false;
        let mut scanned_end = tail.len();
        for (step, (idx, ch)) in after.char_indices().enumerate() {
            bump_url_scan_steps(1);
            if step.is_multiple_of(4096) {
                check_budget()?;
            }
            if is_hard_stop(ch)
                || is_cjk_sentence_end(ch)
                || starts_new_url(&after[idx..])
                || matches!(ch, '”' | '’' | '」' | '』')
            {
                scanned_end = after_rel + idx;
                break;
            }
            if matches!(ch, '?' | '#') {
                hit = true;
                scanned_end = after_rel + idx;
                break;
            }
        }
        qf_cache_until = scanned_end;
        qf_cache_result = hit;
        Ok(hit)
    };
    // Inside an already-active query/fragment, only continue across a full-width
    // comma (`，` / `、`) when the remainder up to the next token boundary has
    // NO CJK sentence-ending punctuation AND contains a strict ASCII query
    // parameter (`&key=value`) or `#fragment` (never ordinary prose like `AT&T`).
    let is_ascii_query_param = |rest: &str| -> bool {
        let mut key_len = 0usize;
        for ch in rest.chars() {
            if ch == '=' {
                return key_len > 0;
            }
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '~' | '%') {
                key_len += 1;
            } else {
                return false;
            }
        }
        false
    };
    let is_lowercase_query_param = |rest: &str| -> bool {
        let mut chars = rest.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if !first.is_ascii_lowercase() {
            return false;
        }
        let mut key_len = 1usize;
        for ch in chars {
            if ch == '=' {
                return key_len >= 2;
            }
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '~' | '%') {
                key_len += 1;
            } else {
                return false;
            }
        }
        false
    };
    // Lazy strict-O(seg_len) three-pass precomputed index for BOTH `query_continues_after_comma`
    // AND `quoted_query_value_close_end` (`R54-P1-04`, `R55-P1-04`, `R55-P1-05`, `R57-P1-07`):
    // - Pass 1 matches all four typographic quote pairs with stacks (applying the shared
    //   word-internal apostrophe predicate BEFORE decrementing single-quote depth so
    //   `‘O’Reilly’` never splits on `O’Reilly`), producing O(1) `matched_close` lookup.
    // - Pass 2 partitions `tail[..seg_end]` into non-overlapping span IDs and emits per-char
    //   event flags (poisoning ancestor frame-open events in O(1) via `open_event_idx`).
    // - Pass 3 walks events backward in strict O(seg_len) to precompute `continues_at[idx]`,
    //   giving strict O(1) per-query lookup with ZERO binary search and 100% step instrumentation!
    struct QCommaIndex {
        seg_end: usize,
        matched_close: std::collections::HashMap<usize, usize>,
        continues_at: Vec<u8>,
    }
    let mut qcomma_index: Option<QCommaIndex> = None;
    let is_word_internal_squote = |slice: &str, idx: usize, ch_len: usize| -> bool {
        let prev = slice[..idx].chars().next_back();
        let next = slice[idx + ch_len..].chars().next();
        prev.is_some_and(char::is_alphabetic) && next.is_some_and(char::is_alphabetic)
    };
    let ensure_qcomma_index = |slot: &mut Option<QCommaIndex>| -> crate::Result<()> {
        if slot.is_some() {
            return Ok(());
        }
        // Pass 1: find `seg_end` and match same-kind quote openers/closers in strict O(seg_len).
        let mut seg_end = tail.len();
        let mut dq_stack: Vec<usize> = Vec::new();
        let mut sq_stack: Vec<usize> = Vec::new();
        let mut cq_stack: Vec<usize> = Vec::new();
        let mut wcq_stack: Vec<usize> = Vec::new();
        let mut matched_close: std::collections::HashMap<usize, usize> =
            std::collections::HashMap::new();
        for (step, (idx, ch)) in tail.char_indices().enumerate() {
            bump_url_scan_steps(1);
            if step.is_multiple_of(4096) {
                check_budget()?;
            }
            if is_hard_stop(ch) || starts_new_url(&tail[idx..]) {
                seg_end = idx;
                break;
            }
            match ch {
                '“' => dq_stack.push(idx),
                '‘' => sq_stack.push(idx),
                '「' => cq_stack.push(idx),
                '『' => wcq_stack.push(idx),
                '”' => {
                    if let Some(open) = dq_stack.pop() {
                        matched_close.insert(open, idx + ch.len_utf8());
                    }
                }
                '’' => {
                    if !is_word_internal_squote(tail, idx, ch.len_utf8())
                        && let Some(open) = sq_stack.pop()
                    {
                        matched_close.insert(open, idx + ch.len_utf8());
                    }
                }
                '」' => {
                    if let Some(open) = cq_stack.pop() {
                        matched_close.insert(open, idx + ch.len_utf8());
                    }
                }
                '』' => {
                    if let Some(open) = wcq_stack.pop() {
                        matched_close.insert(open, idx + ch.len_utf8());
                    }
                }
                _ => {}
            }
        }
        // Pass 2: assign per-char span IDs & event flags in strict amortized O(seg_len).
        const FLAG_STOP: u8 = 1 << 0;
        const FLAG_CJK_END: u8 = 1 << 1;
        const FLAG_ANY_TAIL: u8 = 1 << 2;
        const FLAG_STRONG_OR_QUOTE: u8 = 1 << 3;
        struct ActiveFrame {
            open_event_idx: usize,
            close_end: usize,
            seg_sid: u32,
            poisoned: bool,
        }
        let mut num_spans: u32 = 1;
        let mut root_sid: u32 = 0;
        let mut root_poisoned = false;
        let mut active_stack: Vec<ActiveFrame> = Vec::new();
        let seg = &tail[..seg_end];
        let mut char_events: Vec<(usize, u32, u8)> = Vec::with_capacity(seg.len());
        for (step, (idx, ch)) in seg.char_indices().enumerate() {
            bump_url_scan_steps(1);
            if step.is_multiple_of(4096) {
                check_budget()?;
            }
            let cur_sid = active_stack.last().map_or(root_sid, |f| f.seg_sid);
            if is_cjk_sentence_end(ch) {
                char_events.push((idx, cur_sid, FLAG_CJK_END));
                continue;
            }
            match ch {
                '“' | '‘' | '「' | '『' => {
                    let top_close = active_stack.last().map(|f| f.close_end);
                    let nested_close = matched_close
                        .get(&idx)
                        .copied()
                        .filter(|&c| top_close.is_none_or(|tc| c < tc));
                    if let Some(close_end) = nested_close {
                        let open_event_idx = char_events.len();
                        char_events.push((idx, cur_sid, FLAG_STRONG_OR_QUOTE));
                        let child_sid = num_spans;
                        num_spans += 1;
                        active_stack.push(ActiveFrame {
                            open_event_idx,
                            close_end,
                            seg_sid: child_sid,
                            poisoned: false,
                        });
                    } else {
                        // Unclosed opener OR crossing opener (`my_close > top.close_end`):
                        // terminate the current segment at `idx`, poison any enclosing
                        // unpoisoned frames ONCE (amortized O(1) per frame), and begin a
                        // fresh depth-0 segment right after `idx`.
                        let is_unclosed = !matched_close.contains_key(&idx);
                        char_events.push((idx, cur_sid, FLAG_STOP));
                        if let Some(top) = active_stack.last_mut() {
                            let new_seg = num_spans;
                            num_spans += 1;
                            top.seg_sid = new_seg;
                            if is_unclosed {
                                for k in (0..active_stack.len()).rev() {
                                    bump_url_scan_steps(1);
                                    if active_stack[k].poisoned {
                                        break;
                                    }
                                    active_stack[k].poisoned = true;
                                    let open_ev = active_stack[k].open_event_idx;
                                    char_events[open_ev].2 = FLAG_STOP;
                                    if k > 0 {
                                        let next_parent_seg = num_spans;
                                        num_spans += 1;
                                        active_stack[k - 1].seg_sid = next_parent_seg;
                                    } else if !root_poisoned {
                                        root_poisoned = true;
                                        let next_root = num_spans;
                                        num_spans += 1;
                                        root_sid = next_root;
                                    }
                                }
                            }
                        } else {
                            let new_root = num_spans;
                            num_spans += 1;
                            root_sid = new_root;
                            root_poisoned = false;
                        }
                    }
                }
                '”' | '’' | '」' | '』' => {
                    if ch == '’' && is_word_internal_squote(tail, idx, ch.len_utf8()) {
                        char_events.push((idx, cur_sid, 0));
                        continue;
                    }
                    let after_close = idx + ch.len_utf8();
                    char_events.push((idx, cur_sid, FLAG_STOP));
                    if active_stack
                        .last()
                        .is_some_and(|f| f.close_end == after_close)
                    {
                        active_stack.pop();
                        if active_stack.is_empty() {
                            root_poisoned = false;
                        }
                    }
                }
                '#' => {
                    char_events.push((idx, cur_sid, FLAG_ANY_TAIL | FLAG_STRONG_OR_QUOTE));
                }
                '&' => {
                    let param_rest = &seg[idx + 1..];
                    let mut flags = 0u8;
                    if is_ascii_query_param(param_rest) {
                        flags |= FLAG_ANY_TAIL;
                        if is_lowercase_query_param(param_rest) {
                            flags |= FLAG_STRONG_OR_QUOTE;
                        }
                    }
                    char_events.push((idx, cur_sid, flags));
                }
                _ => {
                    char_events.push((idx, cur_sid, 0));
                }
            }
        }
        // Pass 3: single backward sweep producing strict O(1) `continues_at[idx]` lookup.
        const SEEN_ANY: u8 = 1 << 0;
        const SEEN_STRONG: u8 = 1 << 1;
        const STOPPED_BY_CJK: u8 = 1 << 2;
        let mut continues_at = vec![0u8; seg_end];
        let mut span_state = vec![0u8; num_spans as usize];
        for (step, &(idx, sid, flags)) in char_events.iter().rev().enumerate() {
            bump_url_scan_steps(1);
            if step.is_multiple_of(4096) {
                check_budget()?;
            }
            let st = &mut span_state[sid as usize];
            if (flags & FLAG_STOP) != 0 {
                *st = 0;
            } else if (flags & FLAG_CJK_END) != 0 {
                *st = STOPPED_BY_CJK;
            } else {
                if (flags & FLAG_ANY_TAIL) != 0 {
                    *st |= SEEN_ANY;
                }
                if (flags & FLAG_STRONG_OR_QUOTE) != 0 {
                    *st |= SEEN_STRONG;
                }
            }
            if (*st & SEEN_ANY) != 0 && ((*st & STOPPED_BY_CJK) == 0 || (*st & SEEN_STRONG) != 0) {
                continues_at[idx] = 1;
            }
        }
        *slot = Some(QCommaIndex {
            seg_end,
            matched_close,
            continues_at,
        });
        Ok(())
    };
    let query_continues_from_index = |qidx: &QCommaIndex, after_rel: usize| -> bool {
        bump_url_scan_steps(1);
        after_rel < qidx.seg_end && qidx.continues_at[after_rel] != 0
    };
    let query_continues_after_comma =
        |after_rel: usize, qcomma_slot: &mut Option<QCommaIndex>| -> crate::Result<bool> {
            ensure_qcomma_index(qcomma_slot)?;
            Ok(query_continues_from_index(
                qcomma_slot.as_ref().unwrap(),
                after_rel,
            ))
        };

    // Inside an already-active query/fragment, recognize balanced typographic
    // quotes (`“…”`, `‘…’`, `「…」`, `『…』`) that belong to a query value rather than
    // trailing prose (`R15-P1-06`, `R16-P1-06`, `R55-P1-04`, `R55-P1-05`):
    // uses O(1) `QCommaIndex::matched_close` lookup (respecting word-internal `’`
    // inside `‘O’Reilly’`) so unclosed opening quotes NEVER rescan quadratically!
    let has_query_value_continuation = |after: &str, prev_ch: Option<char>| -> bool {
        let bytes = after.as_bytes();
        match bytes.first().copied() {
            // `+private` and `%20private` are always query-value continuations (`R56-P1-05`).
            Some(b'+') => bytes
                .get(1)
                .is_some_and(|&b| !b.is_ascii_whitespace() && !b.is_ascii_control()),
            Some(b'%') => {
                bytes.get(1).is_some_and(u8::is_ascii_hexdigit)
                    && bytes.get(2).is_some_and(u8::is_ascii_hexdigit)
            }
            Some(b'_' | b'-' | b'~' | b':' | b'=' | b',' | b'*' | b'@')
                if matches!(prev_ch, Some('=' | '?' | '#' | '+' | '&' | ',' | ':')) =>
            {
                bytes
                    .get(1)
                    .is_some_and(|&b| !b.is_ascii_whitespace() && !b.is_ascii_control())
            }
            _ => false,
        }
    };
    let ends_with_percent_encoded = |before: &str| -> bool {
        let bytes = before.as_bytes();
        bytes.len() >= 3
            && bytes[bytes.len() - 3] == b'%'
            && bytes[bytes.len() - 2].is_ascii_hexdigit()
            && bytes[bytes.len() - 1].is_ascii_hexdigit()
    };
    let quoted_query_value_close_end = |prev_ch: Option<char>,
                                        open_rel: usize,
                                        qcomma_slot: &mut Option<QCommaIndex>|
     -> crate::Result<Option<usize>> {
        ensure_qcomma_index(qcomma_slot)?;
        let qidx = qcomma_slot.as_ref().unwrap();
        let Some(&close_end) = qidx.matched_close.get(&open_rel) else {
            return Ok(None);
        };
        let after_close = &tail[close_end..];
        if has_immediate_url_continuation(after_close)
            || has_query_value_continuation(after_close, prev_ch)
            || query_continues_from_index(qidx, close_end)
        {
            return Ok(Some(close_end));
        }
        // Accept a terminal quoted query-value segment when preceded by a query/value
        // delimiter (`=`, `?`, `#`, `+`, `&`, `,`, `:`) OR percent-encoded delimiter
        // (`%20`, etc.) so multi-segment quoted queries like `?q=‘O’Reilly’+“private”`
        // and `?q=‘O’Reilly’%20“private”` strip completely (`R57-P1-08`).
        if matches!(prev_ch, Some('=' | '?' | '#' | '+' | '&' | ',' | ':'))
            || ends_with_percent_encoded(&tail[..open_rel])
        {
            let clean_boundary = after_close.is_empty()
                || after_close.chars().next().is_some_and(|c| {
                    is_hard_stop(c)
                        || is_cjk_sentence_end(c)
                        || matches!(
                            c,
                            '&' | '#'
                                | '\''
                                | '，'
                                | '、'
                                | ','
                                | '.'
                                | ';'
                                | '!'
                                | ')'
                                | ']'
                                | '）'
                                | '】'
                                | '》'
                                | '”'
                                | '’'
                                | '」'
                                | '』'
                        )
                });
            return Ok(clean_boundary.then_some(close_end));
        }
        Ok(None)
    };

    let mut end = start + slen;
    let mut open_paren = 0usize;
    let mut md_epoch = 0usize;
    let mut open_brack = 0usize;
    let mut open_fw_paren = 0usize;
    let mut open_fw_brack = 0usize;
    let mut open_fw_angle = 0usize;
    let mut open_dquote = 0usize;
    let mut open_squote = 0usize;
    let mut open_cquote = 0usize;
    let mut open_wcquote = 0usize;
    let mut in_query_or_frag = false;
    let mut in_internal_squote = false;
    let mut quoted_span_until = 0usize;

    for (step, (rel, ch)) in tail.char_indices().enumerate() {
        bump_url_scan_steps(1);
        if step.is_multiple_of(4096) {
            check_budget()?;
        }
        if rel < quoted_span_until {
            // Keep ASCII paren depth & `md_epoch` in exact lockstep with `scan_md_closer`
            // and CommonMark §6.3 even inside quoted query values (`R57-P1-07`, `R57-P1-08`).
            if ch == '(' {
                open_paren += 1;
            } else if ch == ')' {
                if open_paren > 0 {
                    open_paren -= 1;
                } else {
                    md_epoch += 1;
                }
            }
            end = start + slen + rel + ch.len_utf8();
            continue;
        }
        if is_hard_stop(ch) {
            break;
        }
        if opened_by_single_quote && ch == '\'' {
            // Consolidated symmetric RFC 3986 §3.3/§3.4/§3.5 path/query/fragment punctuation
            // (`R59-P1-06`, `R60-F06`, `R62-P1-03`, `R63-P1-03`, `R65-P1-03`, `R66-P1-03`):
            // EVERY RFC 3986 `pchar / "/"` (and `?` / `#` in query/fragment) is symmetrically
            // recognized on both sides of an internal `'`, while prose-ambiguous punctuation
            // (`.`, `?`, `!`, `:`, `,`, `;`, `'`) requires a valid following RFC 3986 char
            // (or closing outer `'` on a single-quoted query value) and rejects a new URL scheme.
            let is_rfc3986_pchar_or_slash = |c: char| {
                matches!(
                    c,
                    '+' | '&'
                        | '='
                        | '_'
                        | '-'
                        | '/'
                        | '~'
                        | '%'
                        | ','
                        | ';'
                        | '$'
                        | ':'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '!'
                        | '*'
                        | '.'
                        | '@'
                        | '\''
                )
            };
            let is_rfc3986_query_punct =
                |c: char| is_rfc3986_pchar_or_slash(c) || matches!(c, '?' | '#');
            let is_rfc3986_query_char = |c: char| c.is_alphanumeric() || is_rfc3986_query_punct(c);
            let prev_in_url = tail[..rel].chars().next_back().is_some_and(|c| {
                c.is_alphanumeric()
                    || if in_query_or_frag {
                        is_rfc3986_query_punct(c)
                    } else {
                        is_rfc3986_pchar_or_slash(c)
                    }
            });
            let next_ch = tail[rel + 1..].chars().next();
            let next_pct_hex = next_ch == Some('%')
                && tail
                    .as_bytes()
                    .get(rel + 2..rel + 4)
                    .is_some_and(|h| h[0].is_ascii_hexdigit() && h[1].is_ascii_hexdigit());
            let next_query_cont = matches!(next_ch, Some('+' | '&' | '#' | '=')) || next_pct_hex;
            // Balanced `)` closes an open `(` inside EITHER path (`/Products('Milk')?lang=en`)
            // OR query/fragment (`?q=foo+('bar')`) (`R66-P1-03`).
            let next_balanced_paren = open_paren > 0 && next_ch == Some(')');
            // Prose-ambiguous RFC 3986 punctuation (`.`, `?`, `!`, `:`, `,`, `;`, `'`, and
            // unmatched `)` / `]` inside quoted query values like `?q=')'&ref=abc`) is allowed
            // uniformly when followed by an RFC 3986 char (or closing outer `'` on a quoted
            // value) and never starting a new URL scheme (`R66-P1-03`).
            let next_guarded_rfc_punct = matches!(
                next_ch,
                Some('.' | '?' | '!' | ':' | ',' | ';' | '\'' | ')' | ']')
            ) && tail.get(rel + 2..).is_some_and(|after_sep| {
                let starts_new_url = [
                    "http://",
                    "https://",
                    "'http://",
                    "'https://",
                    "\"http://",
                    "\"https://",
                    "<http://",
                    "<https://",
                ]
                .iter()
                .any(|p| {
                    after_sep
                        .get(..p.len())
                        .is_some_and(|head| head.eq_ignore_ascii_case(p))
                });
                !starts_new_url
                    && ((next_ch == Some('\'') && in_query_or_frag)
                        || after_sep.chars().next().is_some_and(is_rfc3986_query_char))
            });
            let next_url_cont = next_ch.is_some_and(char::is_alphanumeric)
                || next_query_cont
                || next_balanced_paren
                || next_guarded_rfc_punct
                || matches!(
                    next_ch,
                    Some('_' | '-' | '/' | '~' | '(' | '[' | '$' | '@' | '*')
                );
            let keep_internal_apostrophe = if prev_in_url && next_url_cont {
                if md_title_index.is_none() {
                    *md_title_index = Some(MdTitleIndex::build(text, cancel, deadline)?);
                }
                let idx_ref = md_title_index.as_ref().unwrap();
                let look_abs = start + slen + rel + 1;
                // Skip past a guarded leading `?` when checking `has_query_delim_before_hard_stop`
                // so a trailing prose `'?` can never satisfy the delimiter check on itself!
                let delim_look_abs = if next_ch == Some('?') {
                    look_abs + 1
                } else {
                    look_abs
                };
                idx_ref.has_raw_squote_before_hard_stop(look_abs)
                    || (in_query_or_frag
                        && (next_query_cont
                            || idx_ref.has_query_delim_before_hard_stop(delim_look_abs)
                            || (next_ch.is_some_and(char::is_alphanumeric)
                                && idx_ref.reaches_eof_without_hard_stop(look_abs))))
            } else {
                false
            };
            if !keep_internal_apostrophe {
                break;
            }
            if !is_word_internal_squote(tail, rel, ch.len_utf8()) {
                in_internal_squote = !in_internal_squote;
            }
        } else if ch == '\''
            && in_query_or_frag
            && !is_word_internal_squote(tail, rel, ch.len_utf8())
        {
            in_internal_squote = !in_internal_squote;
        }
        let after_rel = rel + ch.len_utf8();
        let after = &tail[after_rel..];
        if opened_by_angle {
            end = start + slen + after_rel;
            continue;
        }
        let prev_in_tail = tail[..rel].chars().next_back();
        match ch {
            '?' | '#' => in_query_or_frag = true,
            '(' => open_paren += 1,
            '[' => open_brack += 1,
            '（' => open_fw_paren += 1,
            '【' => open_fw_brack += 1,
            '《' => open_fw_angle += 1,
            '“' => {
                if in_query_or_frag {
                    if let Some(close_end) =
                        quoted_query_value_close_end(prev_in_tail, rel, &mut qcomma_index)?
                    {
                        quoted_span_until = close_end;
                        end = start + slen + quoted_span_until;
                        continue;
                    }
                    if !has_explicit_closer_ahead(after_rel, open_paren, md_epoch, md_title_index)?
                        && !query_continues_after_comma(after_rel, &mut qcomma_index)?
                    {
                        break;
                    }
                }
                open_dquote += 1;
            }
            '‘' => {
                if in_query_or_frag {
                    if let Some(close_end) =
                        quoted_query_value_close_end(prev_in_tail, rel, &mut qcomma_index)?
                    {
                        quoted_span_until = close_end;
                        end = start + slen + quoted_span_until;
                        continue;
                    }
                    if !has_explicit_closer_ahead(after_rel, open_paren, md_epoch, md_title_index)?
                        && !query_continues_after_comma(after_rel, &mut qcomma_index)?
                    {
                        break;
                    }
                }
                open_squote += 1;
            }
            '「' => {
                if in_query_or_frag {
                    if let Some(close_end) =
                        quoted_query_value_close_end(prev_in_tail, rel, &mut qcomma_index)?
                    {
                        quoted_span_until = close_end;
                        end = start + slen + quoted_span_until;
                        continue;
                    }
                    if !has_explicit_closer_ahead(after_rel, open_paren, md_epoch, md_title_index)?
                        && !query_continues_after_comma(after_rel, &mut qcomma_index)?
                    {
                        break;
                    }
                }
                open_cquote += 1;
            }
            '『' => {
                if in_query_or_frag {
                    if let Some(close_end) =
                        quoted_query_value_close_end(prev_in_tail, rel, &mut qcomma_index)?
                    {
                        quoted_span_until = close_end;
                        end = start + slen + quoted_span_until;
                        continue;
                    }
                    if !has_explicit_closer_ahead(after_rel, open_paren, md_epoch, md_title_index)?
                        && !query_continues_after_comma(after_rel, &mut qcomma_index)?
                    {
                        break;
                    }
                }
                open_wcquote += 1;
            }
            ')' => {
                // Inside a query/fragment, a literal `)` inside an open single-quoted value
                // (`?q=')'&ref=abc#frag`) OR followed by a continuing RFC 3986 query token
                // (including `,books`, `(books)`, `;`, `:`, `!`, `'`, while blocking wrapped
                // adjacent URLs like `)(https://...)` and preserving enclosed `(url)` / Markdown
                // links) continues cleanly (`R66/R69/R70/R71-P1-03`).
                let query_continues = in_query_or_frag
                    && (in_internal_squote
                        || ((!enclosed_paren || opened_by_quote)
                            && after_continues_query_token(after_rel)?));
                if open_paren > 0 {
                    open_paren -= 1;
                } else if query_continues {
                    md_epoch += 1;
                } else if enclosed_paren {
                    if !has_immediate_url_continuation(after) {
                        break;
                    }
                    md_epoch += 1;
                } else if !(has_immediate_url_continuation(after)
                    || (!in_query_or_frag && path_reaches_qf(after_rel)?))
                {
                    break;
                } else {
                    md_epoch += 1;
                }
            }
            ']' => {
                let query_continues = in_query_or_frag
                    && (in_internal_squote
                        || ((!enclosed_brack || opened_by_quote)
                            && after_continues_query_token(after_rel)?));
                if open_brack > 0 {
                    open_brack -= 1;
                } else if query_continues {
                    // Continue inside query/fragment (`?q=']'&ref=abc`, `?q=O'Reilly],books`).
                } else if enclosed_brack {
                    if !has_immediate_url_continuation(after) {
                        break;
                    }
                } else if !(has_immediate_url_continuation(after)
                    || (!in_query_or_frag && path_reaches_qf(after_rel)?))
                {
                    break;
                }
            }
            '）' => {
                if open_fw_paren > 0 {
                    open_fw_paren -= 1;
                } else if enclosed_fw_paren {
                    if !has_immediate_url_continuation(after) {
                        break;
                    }
                } else if !(has_immediate_url_continuation(after)
                    || has_explicit_closer_ahead(after_rel, open_paren, md_epoch, md_title_index)?
                    || (!in_query_or_frag && path_reaches_qf(after_rel)?))
                {
                    break;
                }
            }
            '】' => {
                if open_fw_brack > 0 {
                    open_fw_brack -= 1;
                } else if enclosed_fw_brack {
                    if !has_immediate_url_continuation(after) {
                        break;
                    }
                } else if !(has_immediate_url_continuation(after)
                    || has_explicit_closer_ahead(after_rel, open_paren, md_epoch, md_title_index)?
                    || (!in_query_or_frag && path_reaches_qf(after_rel)?))
                {
                    break;
                }
            }
            '》' => {
                if open_fw_angle > 0 {
                    open_fw_angle -= 1;
                } else if enclosed_fw_angle {
                    if !has_immediate_url_continuation(after) {
                        break;
                    }
                } else if !(has_immediate_url_continuation(after)
                    || has_explicit_closer_ahead(after_rel, open_paren, md_epoch, md_title_index)?
                    || (!in_query_or_frag && path_reaches_qf(after_rel)?))
                {
                    break;
                }
            }
            '”' => {
                if open_dquote > 0 {
                    open_dquote -= 1;
                } else if enclosed_dquote {
                    if !has_immediate_url_continuation(after) {
                        break;
                    }
                } else if !(has_immediate_url_continuation(after)
                    || has_explicit_closer_ahead(after_rel, open_paren, md_epoch, md_title_index)?
                    || (!in_query_or_frag && path_reaches_qf(after_rel)?))
                {
                    break;
                }
            }
            '’' => {
                // Apply the shared word-internal apostrophe predicate BEFORE decrementing
                // `open_squote` so `‘O’Reilly’` never prematurely closes the single quote
                // (`R54-P1-05`, `R55-P1-05`)!
                if is_word_internal_squote(tail, rel, ch.len_utf8()) {
                    // Continue inside the URL token across word-internal apostrophes.
                } else if open_squote > 0 {
                    open_squote -= 1;
                } else if enclosed_squote {
                    if !(has_immediate_url_continuation(after)
                        || has_explicit_closer_ahead(
                            after_rel,
                            open_paren,
                            md_epoch,
                            md_title_index,
                        )?)
                    {
                        break;
                    }
                } else if !(has_immediate_url_continuation(after)
                    || has_explicit_closer_ahead(after_rel, open_paren, md_epoch, md_title_index)?
                    || if in_query_or_frag {
                        query_continues_after_comma(after_rel, &mut qcomma_index)?
                    } else {
                        path_reaches_qf(after_rel)?
                    })
                {
                    break;
                }
            }
            '」' => {
                if open_cquote > 0 {
                    open_cquote -= 1;
                } else if enclosed_cquote {
                    if !has_immediate_url_continuation(after) {
                        break;
                    }
                } else if !(has_immediate_url_continuation(after)
                    || has_explicit_closer_ahead(after_rel, open_paren, md_epoch, md_title_index)?
                    || (!in_query_or_frag && path_reaches_qf(after_rel)?))
                {
                    break;
                }
            }
            '』' => {
                if open_wcquote > 0 {
                    open_wcquote -= 1;
                } else if enclosed_wcquote {
                    if !has_immediate_url_continuation(after) {
                        break;
                    }
                } else if !(has_immediate_url_continuation(after)
                    || has_explicit_closer_ahead(after_rel, open_paren, md_epoch, md_title_index)?
                    || (!in_query_or_frag && path_reaches_qf(after_rel)?))
                {
                    break;
                }
            }
            '。' | '；' | '！' | '？' => {
                if !has_explicit_closer_ahead(after_rel, open_paren, md_epoch, md_title_index)?
                    && (in_query_or_frag || !path_reaches_qf(after_rel)?)
                {
                    break;
                }
            }
            '，' | '、' => {
                let keep =
                    has_explicit_closer_ahead(after_rel, open_paren, md_epoch, md_title_index)?
                        || if in_query_or_frag {
                            query_continues_after_comma(after_rel, &mut qcomma_index)?
                        } else {
                            has_immediate_url_continuation(after) || path_reaches_qf(after_rel)?
                        };
                if !keep {
                    break;
                }
            }
            _ => {}
        }
        end = start + slen + after_rel;
    }

    // Trim any trailing unbalanced wrapper delimiters and trailing sentence
    // punctuation from the right end of the recognized URL span in strict O(n)
    // using precomputed delimiter & query/fragment counts (`R53-P1-04`).
    let mut qf_count = 0usize;
    let mut cnt_lp = 0usize;
    let mut cnt_rp = 0usize;
    let mut cnt_lb = 0usize;
    let mut cnt_rb = 0usize;
    let mut cnt_lfp = 0usize;
    let mut cnt_rfp = 0usize;
    let mut cnt_lfb = 0usize;
    let mut cnt_rfb = 0usize;
    let mut cnt_lfa = 0usize;
    let mut cnt_rfa = 0usize;
    let mut cnt_ldq = 0usize;
    let mut cnt_rdq = 0usize;
    let mut cnt_lsq = 0usize;
    let mut cnt_rsq = 0usize;
    let mut cnt_sq = 0usize;
    let mut cnt_lcq = 0usize;
    let mut cnt_rcq = 0usize;
    let mut cnt_lwc = 0usize;
    let mut cnt_rwc = 0usize;
    let span_slice = &text[start..end];
    for (step, (ci, c)) in span_slice.char_indices().enumerate() {
        bump_url_scan_steps(1);
        if step.is_multiple_of(4096) {
            check_budget()?;
        }
        match c {
            '?' | '#' => qf_count += 1,
            '(' => cnt_lp += 1,
            ')' => cnt_rp += 1,
            '[' => cnt_lb += 1,
            ']' => cnt_rb += 1,
            '（' => cnt_lfp += 1,
            '）' => cnt_rfp += 1,
            '【' => cnt_lfb += 1,
            '】' => cnt_rfb += 1,
            '《' => cnt_lfa += 1,
            '》' => cnt_rfa += 1,
            '“' => cnt_ldq += 1,
            '”' => cnt_rdq += 1,
            '‘' => cnt_lsq += 1,
            '\'' => cnt_sq += 1,
            '’' => {
                if !is_word_internal_squote(span_slice, ci, c.len_utf8()) {
                    cnt_rsq += 1;
                }
            }
            '「' => cnt_lcq += 1,
            '」' => cnt_rcq += 1,
            '『' => cnt_lwc += 1,
            '』' => cnt_rwc += 1,
            _ => {}
        }
    }
    let mut trim_steps = 0usize;
    loop {
        if end <= start + slen {
            break;
        }
        bump_url_scan_steps(1);
        trim_steps += 1;
        if trim_steps.is_multiple_of(4096) {
            check_budget()?;
        }
        let slice = &text[start..end];
        let Some(last) = slice.chars().next_back() else {
            break;
        };
        let has_qf = qf_count > 0;
        let trim_last = match last {
            ')' => cnt_rp > cnt_lp,
            ']' => cnt_rb > cnt_lb,
            '）' => cnt_rfp > cnt_lfp,
            '】' => cnt_rfb > cnt_lfb,
            '》' => cnt_rfa > cnt_lfa,
            '”' => cnt_rdq > cnt_ldq,
            '’' => cnt_rsq > cnt_lsq,
            '」' => cnt_rcq > cnt_lcq,
            '』' => cnt_rwc > cnt_lwc,
            '（' | '【' | '《' | '“' | '‘' | '「' | '『' => true,
            '\'' => opened_by_single_quote && !cnt_sq.is_multiple_of(2),
            '.' | ',' | ';' | ':' | '!' | '，' | '。' | '；' | '、' | '！' | '？' => true,
            '?' => !has_qf,
            _ => false,
        };
        if !trim_last {
            break;
        }
        match last {
            '?' | '#' => qf_count = qf_count.saturating_sub(1),
            '(' => cnt_lp = cnt_lp.saturating_sub(1),
            ')' => cnt_rp = cnt_rp.saturating_sub(1),
            '[' => cnt_lb = cnt_lb.saturating_sub(1),
            ']' => cnt_rb = cnt_rb.saturating_sub(1),
            '（' => cnt_lfp = cnt_lfp.saturating_sub(1),
            '）' => cnt_rfp = cnt_rfp.saturating_sub(1),
            '【' => cnt_lfb = cnt_lfb.saturating_sub(1),
            '】' => cnt_rfb = cnt_rfb.saturating_sub(1),
            '《' => cnt_lfa = cnt_lfa.saturating_sub(1),
            '》' => cnt_rfa = cnt_rfa.saturating_sub(1),
            '“' => cnt_ldq = cnt_ldq.saturating_sub(1),
            '”' => cnt_rdq = cnt_rdq.saturating_sub(1),
            '‘' => cnt_lsq = cnt_lsq.saturating_sub(1),
            '\'' => cnt_sq = cnt_sq.saturating_sub(1),
            '’' => cnt_rsq = cnt_rsq.saturating_sub(1),
            '「' => cnt_lcq = cnt_lcq.saturating_sub(1),
            '」' => cnt_rcq = cnt_rcq.saturating_sub(1),
            '『' => cnt_lwc = cnt_lwc.saturating_sub(1),
            '』' => cnt_rwc = cnt_rwc.saturating_sub(1),
            _ => {}
        }
        end -= last.len_utf8();
    }
    Ok(end)
}

/// Stage 2: Pure query/fragment removal & display-path redaction on an already
/// recognized URL span (`R13-P1-07`).
// Adjacent Chinese date labels and quoted prose become percent-encoded
// path segments if handed to the URL parser. Accept only bounded, explicit
// prose forms. Never split a query or fragment, or bypass path redaction.
fn source_prose_boundary(raw: &str, following: &str) -> usize {
    if raw.contains(['?', '#']) {
        return raw.len();
    }
    if let Some((link, first)) = raw.rsplit_once("（“")
        && (1..=12).contains(&first.len())
        && first.bytes().all(|b| b.is_ascii_alphabetic())
        && following.starts_with(' ')
        && following[..following.floor_char_boundary(1024)]
            .split(['\r', '\n'])
            .next()
            .is_some_and(|line| line.contains("”）"))
    {
        return link.len();
    }
    let Some((link, suffix)) = raw.rsplit_once(['（', '，']) else {
        return raw.len();
    };
    let suffix = suffix.trim_end_matches([':', '：']);
    if !matches!(
        suffix,
        "于" | "读取于"
            | "抓取于"
            | "访问于"
            | "查阅于"
            | "检索于"
            | "读取时间"
            | "抓取时间"
            | "访问时间"
            | "查阅时间"
            | "检索时间"
    ) {
        return raw.len();
    }
    let remaining = following.trim_start_matches([':', '：']);
    if !remaining.starts_with(char::is_whitespace) {
        return raw.len();
    }
    let date = remaining.trim_start().as_bytes();
    if matches!(
        date,
        [b'0'..=b'9', b'0'..=b'9', b'0'..=b'9', b'0'..=b'9', b'-', ..]
    ) {
        link.len()
    } else {
        raw.len()
    }
}

fn strip_url_query_and_fragment(raw_url: &str) -> String {
    let base_part = raw_url.split_once('?').map(|(p, _)| p).unwrap_or(raw_url);
    let base_part = base_part
        .split_once('#')
        .map(|(p, _)| p)
        .unwrap_or(base_part);
    if let Ok(parsed) = Url::parse(raw_url).or_else(|_| Url::parse(base_part))
        && matches!(parsed.scheme(), "http" | "https")
        && let Some(host) = parsed.host_str()
    {
        let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
        let display_path = redact_display_path(parsed.path());
        format!(
            "{}://{}{}{}",
            parsed.scheme(),
            host.to_ascii_lowercase(),
            port,
            display_path
        )
    } else {
        base_part.to_owned()
    }
}

/// Sanitize every embedded `http://` / `https://` URL inside arbitrary research
/// titles, excerpts, and model-generated answer text so query strings, fragments,
/// userinfo, and opaque path tokens never reach model history or final answers (P1-07).
/// Strictly O(n) single-pass with incremental per-line opener tracking (`R52-P1-05`).
pub(crate) fn sanitize_embedded_urls(text: &str) -> String {
    sanitize_embedded_urls_bounded(text, None, None).unwrap_or_else(|_| text.to_owned())
}

pub(crate) fn sanitize_embedded_urls_bounded(
    text: &str,
    cancel: Option<&AtomicBool>,
    deadline: Option<Instant>,
) -> crate::Result<String> {
    if !text.contains("://") {
        return Ok(text.to_owned());
    }
    let mut out = String::with_capacity(text.len());
    let mut openers = LineOpeners::default();
    let mut md_title_index: Option<MdTitleIndex> = None;
    let mut i = 0;
    let mut steps = 0usize;
    while i < text.len() {
        steps += 1;
        if steps.is_multiple_of(8192) {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Err(inference::CANCELLED.into());
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return Err(crate::inference::WALL_CLOCK_EXCEEDED.into());
            }
        }
        let rem = &text[i..];
        let scheme_len = if rem
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
        {
            Some(8)
        } else if rem
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
        {
            Some(7)
        } else {
            None
        };
        let Some(slen) = scheme_len else {
            let ch = rem.chars().next().unwrap();
            out.push(ch);
            openers.push(ch);
            i += ch.len_utf8();
            continue;
        };
        let end = find_embedded_url_end(
            text,
            i,
            slen,
            &openers,
            &mut md_title_index,
            cancel,
            deadline,
        )?;
        let end = i + source_prose_boundary(&text[i..end], &text[end..]);
        for ch in text[i..end].chars() {
            openers.push(ch);
        }
        out.push_str(&strip_url_query_and_fragment(&text[i..end]));
        i = end;
    }
    Ok(out)
}

impl Page {
    #[cfg(test)]
    pub(super) fn search(query: &str) -> Self {
        Self::search_with(SearchProvider::DuckDuckGo, query)
    }

    pub(super) fn search_with(provider: SearchProvider, query: &str) -> Self {
        let args = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", query)
            .finish();
        match provider {
            SearchProvider::DuckDuckGo => Self {
                host: DDG_HOST.into(),
                path: format!("/html/?{args}"),
                search_provider: Some(provider),
            },
            SearchProvider::Bing => Self {
                host: BING_HOST.into(),
                path: format!("/search?{args}&setlang=zh-Hans"),
                search_provider: Some(provider),
            },
        }
    }

    // Only the response parser below can mint a source. The model receives
    // opaque turn-local indices and cannot specify a URL or change a path.
    pub(super) fn from_result(raw: &str) -> Option<Self> {
        let url = Url::parse(raw).ok()?;
        let host = url.domain()?.to_ascii_lowercase();
        if !valid_public_host(&host)
            || SearchProvider::DuckDuckGo.owns_host(&host)
            || SearchProvider::Bing.owns_host(&host)
        {
            return None;
        }
        let path = validate_path_and_query(raw, &url, false)?;
        Some(Self {
            host,
            path,
            search_provider: None,
        })
    }

    fn resolve_redirect(&self, location: &str) -> Option<Self> {
        let location = location.trim();
        if location.is_empty() || location.len() > 2048 || location.chars().any(char::is_control) {
            return None;
        }
        let base_url = Url::parse(&self.execution_url()).ok()?;
        let next = base_url.join(location).ok()?;
        // Strip fragment per RFC 9110 redirect semantics before validation.
        let mut next = next;
        next.set_fragment(None);
        let next_str = next.as_str();
        let host = next.domain()?.to_ascii_lowercase();
        if !valid_public_host(&host) {
            return None;
        }
        if let Some(provider) = self.search_provider {
            if !provider.owns_host(&host) {
                return None;
            }
            let path = validate_path_and_query(next_str, &next, true)?;
            return Some(Self {
                host,
                path,
                search_provider: Some(provider),
            });
        }
        Self::from_result(next_str)
    }

    pub(crate) fn host(&self) -> &str {
        &self.host
    }

    #[cfg(test)]
    pub(super) fn search_page(&self) -> bool {
        self.search_provider.is_some()
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// Full execution URL (internal only — never persisted to history/citations).
    pub(super) fn execution_url(&self) -> String {
        format!("https://{}{}", self.host, self.path)
    }

    /// Redacted URL safe for model citations, chat history, and UI display.
    /// Strips query/fragment/userinfo and masks high-entropy path segments.
    pub(super) fn display_url(&self) -> String {
        format!("https://{}{}", self.host, redact_display_path(&self.path))
    }

    #[cfg(test)]
    pub(super) fn url(&self) -> String {
        self.display_url()
    }

    #[cfg(test)]
    pub(super) fn candidates(html: &str) -> impl Iterator<Item = (String, Self)> {
        Self::candidates_for(SearchProvider::DuckDuckGo, html)
    }

    pub(super) fn candidates_for(
        provider: SearchProvider,
        html: &str,
    ) -> impl Iterator<Item = (String, Self)> {
        let links = match provider {
            SearchProvider::DuckDuckGo => super::html::results(html),
            SearchProvider::Bing => super::html::bing_results(html),
        };
        links
            .into_iter()
            .filter_map(|(title, address)| Some((title, Self::from_result(&address)?)))
    }

    #[cfg(test)]
    pub(super) fn fetch(
        &self,
        proxy_compat: bool,
        cancel: &AtomicBool,
        endpoint: &inference::Endpoint,
    ) -> Result<FetchedPage, String> {
        self.download_hops_bounded(proxy_compat, cancel, endpoint, None, |host| {
            TlsTarget::new(host.to_owned(), 443)
        })
    }

    pub(crate) fn fetch_with_deadline(
        &self,
        proxy_compat: bool,
        cancel: &AtomicBool,
        endpoint: &inference::Endpoint,
        deadline: Option<Instant>,
    ) -> Result<FetchedPage, String> {
        self.download_hops_bounded(proxy_compat, cancel, endpoint, deadline, |host| {
            TlsTarget::new(host.to_owned(), 443)
        })
    }

    #[cfg(test)]
    fn download_hops(
        &self,
        proxy_compat: bool,
        cancel: &AtomicBool,
        endpoint: &inference::Endpoint,
        resolve_target: impl FnMut(&str) -> TlsTarget + Send,
    ) -> Result<FetchedPage, String> {
        self.download_hops_bounded(proxy_compat, cancel, endpoint, None, resolve_target)
    }

    fn download_hops_bounded(
        &self,
        proxy_compat: bool,
        cancel: &AtomicBool,
        endpoint: &inference::Endpoint,
        deadline: Option<Instant>,
        mut resolve_target: impl FnMut(&str) -> TlsTarget + Send,
    ) -> Result<FetchedPage, String> {
        let check = || {
            if cancel.load(Ordering::Acquire) || endpoint.is_revoked() {
                Err(inference::CANCELLED.into())
            } else if deadline.is_some_and(|d| Instant::now() >= d) {
                Err("公开研究超出时间预算，已停止。".into())
            } else {
                Ok(())
            }
        };
        let mut current = self.clone();
        // The model tool loop already owns a current-thread runtime. A scoped
        // helper keeps network timeouts and cancellation independent of it.
        std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    transport::run(check, async {
                        for hop in 0..=MAX_REDIRECTS {
                            check()?;
                            let hop_timeout = match deadline {
                                Some(d) => {
                                    let rem = d.saturating_duration_since(Instant::now());
                                    if rem.is_zero() {
                                        return Err("公开研究超出时间预算，已停止。".into());
                                    }
                                    HOP_TIMEOUT.min(rem)
                                }
                                None => HOP_TIMEOUT,
                            };
                            let target = resolve_target(current.host());
                            let outcome = tokio::time::timeout(hop_timeout, async {
                                let response =
                                    target.research_get(&current, proxy_compat, check).await?;
                                let status = response.status();
                                if matches!(
                                    status,
                                    StatusCode::MOVED_PERMANENTLY
                                        | StatusCode::FOUND
                                        | StatusCode::SEE_OTHER
                                        | StatusCode::TEMPORARY_REDIRECT
                                        | StatusCode::PERMANENT_REDIRECT
                                ) {
                                    let location = response
                                        .headers()
                                        .get(LOCATION)
                                        .and_then(|h| h.to_str().ok())
                                        .ok_or(FAILED)?;
                                    return Ok::<HopOutcome, String>(HopOutcome::Redirect(
                                        location.to_owned(),
                                    ));
                                }
                                if matches!(
                                    status,
                                    StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT
                                ) {
                                    return Err(READ_TIMEOUT.into());
                                }
                                if status != StatusCode::OK {
                                    return Err(FAILED.into());
                                }
                                let encoding = match response
                                    .headers()
                                    .get_all(CONTENT_ENCODING)
                                    .iter()
                                    .count()
                                {
                                    0 => String::new(),
                                    1 => response
                                        .headers()
                                        .get(CONTENT_ENCODING)
                                        .and_then(|h| h.to_str().ok())
                                        .ok_or("来源使用了不支持的压缩格式")?
                                        .trim()
                                        .to_ascii_lowercase(),
                                    _ => return Err("来源使用了不支持的压缩格式".into()),
                                };
                                let content_type = response
                                    .headers()
                                    .get(CONTENT_TYPE)
                                    .and_then(|h| h.to_str().ok())
                                    .ok_or(FAILED)?
                                    .to_owned();
                                let compressed =
                                    Limited::new(response.into_body(), MAX_COMPRESSED_BYTES)
                                        .collect()
                                        .await
                                        .map_err(|e| {
                                            // A dropped body is still unread. The size limit,
                                            // decoding and content checks remain terminal.
                                            if e.is::<LengthLimitError>() {
                                                FAILED
                                            } else {
                                                transport::NO_RESPONSE
                                            }
                                        })?
                                        .to_bytes();
                                check()?;
                                let raw = decompress_bounded(&compressed, &encoding)?;
                                let html = decode_html_charset(&raw, &content_type)?;
                                Ok(HopOutcome::Document(html))
                            })
                            .await
                            .map_err(|_| READ_TIMEOUT)??;

                            match outcome {
                                HopOutcome::Redirect(location) => {
                                    if hop == MAX_REDIRECTS {
                                        return Err("公开网页重定向次数过多".into());
                                    }
                                    current = current.resolve_redirect(&location).ok_or(FAILED)?;
                                }
                                HopOutcome::Document(html) => {
                                    return Ok(FetchedPage {
                                        html,
                                        final_page: current,
                                        fetched_at: chrono::Local::now().fixed_offset(),
                                    });
                                }
                            }
                        }
                        Err("公开网页重定向次数过多".into())
                    })
                })
                .join()
                .map_err(|_| FAILED.to_owned())?
        })
    }
}

enum HopOutcome {
    Redirect(String),
    Document(String),
}

struct CountingReader<'a> {
    inner: &'a [u8],
    consumed: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl<'a> Read for CountingReader<'a> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.consumed.fetch_add(n, Ordering::Relaxed);
        Ok(n)
    }
}

impl<'a> std::io::BufRead for CountingReader<'a> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        Ok(self.inner)
    }
    fn consume(&mut self, amt: usize) {
        self.inner = &self.inner[amt..];
        self.consumed.fetch_add(amt, Ordering::Relaxed);
    }
}

fn read_bounded_stream(
    mut reader: impl Read,
    consumed: &std::sync::atomic::AtomicUsize,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf).map_err(|_| FAILED)?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > MAX_DECOMPRESSED_BYTES {
            return Err("公开网页解压后体积过大".into());
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() >= RATIO_GUARD_MIN_BYTES {
            let used = consumed.load(Ordering::Relaxed).max(1);
            let ratio_cap = used
                .saturating_mul(MAX_INFLATE_RATIO)
                .max(RATIO_GUARD_FLOOR);
            if out.len() > ratio_cap {
                return Err("公开网页压缩比异常，已拒绝读取".into());
            }
        }
    }
    Ok(out)
}

fn decompress_bounded(compressed: &[u8], encoding: &str) -> Result<Vec<u8>, String> {
    match encoding {
        "" | "identity" => {
            if compressed.len() > MAX_DECOMPRESSED_BYTES {
                return Err("公开网页体积过大".into());
            }
            Ok(compressed.to_vec())
        }
        "gzip" => {
            let consumed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let reader = CountingReader {
                inner: compressed,
                consumed: consumed.clone(),
            };
            read_bounded_stream(MultiGzDecoder::new(reader), &consumed)
        }
        "deflate" => {
            let consumed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let reader = CountingReader {
                inner: compressed,
                consumed: consumed.clone(),
            };
            read_bounded_stream(ZlibDecoder::new(reader), &consumed).or_else(|err| {
                // Only fall back to raw deflate when zlib framing failed (not size/ratio limits).
                if err == FAILED {
                    let raw_consumed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
                    let raw_reader = CountingReader {
                        inner: compressed,
                        consumed: raw_consumed.clone(),
                    };
                    read_bounded_stream(DeflateDecoder::new(raw_reader), &raw_consumed)
                } else {
                    Err(err)
                }
            })
        }
        _ => Err("来源使用了不支持的压缩格式".into()),
    }
}

fn header_charset(content_type: &str) -> Option<&str> {
    for param in content_type.split(';').skip(1) {
        let (key, value) = param.split_once('=')?;
        if key.trim().eq_ignore_ascii_case("charset") {
            let clean = value.trim().trim_matches(|c| c == '"' || c == '\'').trim();
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

/// Sniff `<meta charset=...>` / `<meta http-equiv="Content-Type" content="...; charset=...">`
/// within the first 4096 bytes of an HTML document, skipping HTML comments (`<!-- ... -->`)
/// and ignoring non-`<meta>` elements/text (`R18-P2-07`).
fn sniff_meta_charset(raw: &[u8]) -> Option<String> {
    let head_len = raw.len().min(4096);
    let head = String::from_utf8_lossy(&raw[..head_len]);
    let bytes = head.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel_lt) = head[i..].find('<') else {
            break;
        };
        i += rel_lt;
        if head[i..].starts_with("<!--") {
            let Some(end_comment) = head[i + 4..].find("-->") else {
                break;
            };
            i = i + 4 + end_comment + 3;
            continue;
        }
        let is_meta = head[i..]
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("<meta"))
            && head[i + 5..]
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/');
        if !is_meta {
            i += 1;
            continue;
        }
        // Locate closing `>` of this `<meta ...>` tag while respecting quoted attributes.
        let tag_start = i + 5;
        let mut j = tag_start;
        let mut quote: Option<u8> = None;
        while j < bytes.len() {
            let b = bytes[j];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'>' {
                break;
            }
            j += 1;
        }
        let tag_body = &head[tag_start..j];
        // Parse HTML5 `<meta>` attributes properly so unrelated attributes like
        // `<meta name="description" content="charset=utf-8">` cannot hijack encoding (`R19-P2-04`).
        let tb = tag_body.as_bytes();
        let mut p = 0usize;
        let mut direct_charset: Option<String> = None;
        let mut http_equiv_content_type = false;
        let mut content_attr: Option<String> = None;
        while p < tb.len() {
            while p < tb.len() && (tb[p].is_ascii_whitespace() || tb[p] == b'/') {
                p += 1;
            }
            if p >= tb.len() {
                break;
            }
            let name_start = p;
            while p < tb.len()
                && !tb[p].is_ascii_whitespace()
                && !matches!(tb[p], b'=' | b'/' | b'>')
            {
                p += 1;
            }
            let attr_name = tag_body[name_start..p].to_ascii_lowercase();
            while p < tb.len() && tb[p].is_ascii_whitespace() {
                p += 1;
            }
            let attr_val = if p < tb.len() && tb[p] == b'=' {
                p += 1;
                while p < tb.len() && tb[p].is_ascii_whitespace() {
                    p += 1;
                }
                if p < tb.len() && (tb[p] == b'"' || tb[p] == b'\'') {
                    let q = tb[p];
                    p += 1;
                    let v_start = p;
                    while p < tb.len() && tb[p] != q {
                        p += 1;
                    }
                    let v = &tag_body[v_start..p];
                    if p < tb.len() {
                        p += 1;
                    }
                    Some(v)
                } else {
                    let v_start = p;
                    while p < tb.len() && !tb[p].is_ascii_whitespace() && tb[p] != b'>' {
                        p += 1;
                    }
                    Some(&tag_body[v_start..p])
                }
            } else {
                None
            };
            if let Some(val) = attr_val {
                match attr_name.as_str() {
                    "charset" => {
                        let label = val.trim();
                        if !label.is_empty() && label.len() <= 32 {
                            direct_charset = Some(label.to_owned());
                        }
                    }
                    "http-equiv" => {
                        if val.trim().eq_ignore_ascii_case("content-type") {
                            http_equiv_content_type = true;
                        }
                    }
                    "content" => {
                        content_attr = Some(val.to_owned());
                    }
                    _ => {}
                }
            }
        }
        if let Some(label) = direct_charset {
            return Some(label);
        }
        if http_equiv_content_type
            && let Some(content) = content_attr
            && let Some(label) = header_charset(&content)
        {
            return Some(label.to_owned());
        }
        i = (j + 1).min(bytes.len());
    }
    None
}

pub(crate) fn decode_html_charset(raw: &[u8], content_type: &str) -> Result<String, String> {
    let media = content_type
        .split(';')
        .next()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(media.as_str(), "text/html" | "application/xhtml+xml") {
        return Err("来源没有提供可读取的 HTML 网页".into());
    }
    let encoding = if let Some(label) = header_charset(content_type) {
        encoding_rs::Encoding::for_label(label.as_bytes())
            .ok_or_else(|| "来源使用了不支持的网页字符编码".to_owned())?
    } else if let Some(meta) = sniff_meta_charset(raw) {
        encoding_rs::Encoding::for_label(meta.as_bytes()).unwrap_or(encoding_rs::UTF_8)
    } else {
        encoding_rs::UTF_8
    };
    let (decoded, _, _) = encoding.decode(raw);
    if decoded.len() > MAX_UTF8_BYTES {
        return Err("公开网页正文过大".into());
    }
    Ok(decoded.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{
        Compression,
        write::{GzEncoder, ZlibEncoder},
    };
    use std::io::{BufRead, BufReader, Write};

    #[test]
    fn quoted_text_after_a_source_is_not_an_opaque_path() {
        let s = "来源 https://example.org/index.html（“SQLite is a C-language library.”）";
        assert_eq!(sanitize_embedded_urls(s), s);
        let s = "https://example.org/qvrkzmnbxwplstgyhjfduacn（“Solar power comes from the sun.”）";
        assert_eq!(
            sanitize_embedded_urls(s),
            "https://example.org/[redacted]（“Solar power comes from the sun.”）"
        );
        for url in [
            "https://example.org/?code=KEEP_PRIVATE（“SQLite is here.”）",
            "https://example.org/#KEEP_PRIVATE（“SQLite is here.”）",
            "https://example.org/（“SQLite?code=KEEP_PRIVATE is here.”）",
        ] {
            assert!(!sanitize_embedded_urls(url).contains("KEEP_PRIVATE"));
        }
        for raw in [
            "https://example.org/（“abcdefghijklmnoprstuvwxy",
            "https://example.org/?code=（“Short",
        ] {
            assert_eq!(source_prose_boundary(raw, " is here.”）"), raw.len());
        }
    }

    #[test]
    fn source_dates_are_prose_but_opaque_paths_stay_hidden() {
        for date in [
            "（读取于 2026-12-30）",
            "（访问时间： 2026-12-30）",
            "，抓取于 2026-12-30",
        ] {
            let s = format!("来源 https://example.org/{date}");
            assert_eq!(sanitize_embedded_urls(&s), s);
        }
        let s = sanitize_embedded_urls(
            "https://example.org/qvrkzmnbxwplstgyhjfduacn（读取于 2026-12-30）",
        );
        assert_eq!(s, "https://example.org/[redacted]（读取于 2026-12-30）");
        for url in [
            "https://example.org/?code=KEEP_PRIVATE（读取于 2026-12-30）",
            "https://example.org/#KEEP_PRIVATE（读取于 2026-12-30）",
            "https://example.org/（读取于?code=KEEP_PRIVATE 2026-12-30",
        ] {
            assert!(!sanitize_embedded_urls(url).contains("KEEP_PRIVATE"));
        }
    }

    fn read_http_headers(socket: &mut transport::fixture::Server) -> String {
        let mut input = BufReader::new(socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(input.read_line(&mut headers).unwrap(), 0);
        }
        headers
    }

    #[test]
    fn page_timeout_and_truncated_body_are_retryable_but_refusal_is_not() {
        let endpoint = inference::Endpoint::local("http://127.0.0.1:8000/v1", "").unwrap();
        let cancel = AtomicBool::new(false);
        let page = Page::from_result("https://a.example.org/news").unwrap();
        for (code, body, expected) in [
            (408, "", READ_TIMEOUT),
            (504, "", READ_TIMEOUT),
            (200, "<main>incomplete", transport::NO_RESPONSE),
            (403, "", FAILED),
            (429, "", FAILED),
        ] {
            let (peer, server) = transport::fixture::tls("a.example.org", move |mut socket| {
                let _ = read_http_headers(&mut socket);
                let len = if code == 200 { 200 } else { 0 };
                write!(socket, "HTTP/1.1 {code} Reply\r\nContent-Type: text/html\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}").unwrap();
                socket.flush().unwrap();
            });
            let err = page
                .download_hops(false, &cancel, &endpoint, move |host| {
                    let mut t = TlsTarget::new(host.to_owned(), 443);
                    t.fixture = Some(peer.clone());
                    t
                })
                .unwrap_err();
            server.join().unwrap();
            assert_eq!(err, expected, "HTTP {code}");
        }
    }

    #[test]
    fn public_get_is_anonymous_and_follows_validated_redirects_up_to_five_hops() {
        let endpoint =
            inference::Endpoint::local("http://127.0.0.1:8000/v1", "test-private-key").unwrap();
        let cancel = AtomicBool::new(false);

        // Two-hop redirect across distinct public hosts with strict anonymous headers.
        let (peer_a, server_a) = transport::fixture::tls("a.example.org", move |mut socket| {
            let headers = read_http_headers(&mut socket).to_ascii_lowercase();
            assert!(headers.starts_with("get /news/ http/1.1\r\n"));
            assert!(headers.contains("host: a.example.org\r\n"));
            assert!(headers.contains("accept-encoding: gzip, deflate\r\n"));
            assert!(!headers.contains("br"));
            for secret in [
                "test-private-key",
                "authorization:",
                "cookie:",
                "referer:",
                "proxy-authorization:",
            ] {
                assert!(!headers.contains(secret));
            }
            write!(
                socket,
                "HTTP/1.1 302 Found\r\nLocation: https://b.example.org/final?id=7\r\nSet-Cookie: sid=secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            socket.flush().unwrap();
        });
        let (peer_b, server_b) = transport::fixture::tls("b.example.org", move |mut socket| {
            let headers = read_http_headers(&mut socket).to_ascii_lowercase();
            assert!(headers.starts_with("get /final?id=7 http/1.1\r\n"));
            assert!(headers.contains("host: b.example.org\r\n"));
            // Cookies from hop 1 MUST NOT be forwarded to hop 2.
            assert!(!headers.contains("cookie:"));
            assert!(!headers.contains("sid=secret"));
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello"
            )
            .unwrap();
            socket.flush().unwrap();
        });
        let page = Page::from_result("https://a.example.org/news/").unwrap();
        let fetched = page
            .download_hops(false, &cancel, &endpoint, move |host| {
                let mut t = TlsTarget::new(host.to_owned(), 443);
                t.fixture = Some(if host == "a.example.org" {
                    peer_a.clone()
                } else {
                    peer_b.clone()
                });
                t
            })
            .unwrap();
        server_a.join().unwrap();
        server_b.join().unwrap();
        assert_eq!(fetched.html, "hello");
        assert_eq!(
            fetched.final_page.display_url(),
            "https://b.example.org/final"
        );

        // Reject >5 redirect hops (6th hop must fail).
        let (peer_loop, server_loop) = transport::fixture::tls_sequence(
            "loop.example.org",
            6,
            |i, mut socket| {
                let _ = read_http_headers(&mut socket);
                write!(
                    socket,
                    "HTTP/1.1 302 Found\r\nLocation: /hop/{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    i + 1
                )
                .unwrap();
                socket.flush().unwrap();
            },
        );
        let loop_page = Page::from_result("https://loop.example.org/hop/0").unwrap();
        let err = loop_page
            .download_hops(false, &cancel, &endpoint, move |host| {
                let mut t = TlsTarget::new(host.to_owned(), 443);
                t.fixture = Some(peer_loop.clone());
                t
            })
            .unwrap_err();
        server_loop.join().unwrap();
        assert!(err.contains("重定向"));

        // Reject SSRF redirects (private/loopback/http/non-443).
        for bad_location in [
            "http://b.example.org/plain",
            "https://127.0.0.1/admin",
            "https://secret.local/meta",
            "https://b.example.org:8443/alt",
        ] {
            let loc = bad_location.to_owned();
            let (peer_bad, server_bad) = transport::fixture::tls(
                "a.example.org",
                move |mut socket| {
                    let _ = read_http_headers(&mut socket);
                    write!(
                        socket,
                        "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    socket.flush().unwrap();
                },
            );
            let p = Page::from_result("https://a.example.org/start").unwrap();
            let err = p
                .download_hops(false, &cancel, &endpoint, move |host| {
                    let mut t = TlsTarget::new(host.to_owned(), 443);
                    t.fixture = Some(peer_bad.clone());
                    t
                })
                .unwrap_err();
            server_bad.join().unwrap();
            assert_eq!(err, FAILED, "{bad_location}");
        }
    }

    #[test]
    fn supports_gzip_deflate_gbk_gb18030_and_enforces_ceilings_and_rejects_brotli() {
        let html_utf8 = "<html><title>行情</title><main>今日A股上证指数走势平稳，成交额保持活跃。</main></html>";

        // Gzip
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(html_utf8.as_bytes()).unwrap();
        let gz_bytes = gz.finish().unwrap();
        let out = decompress_bounded(&gz_bytes, "gzip").unwrap();
        assert_eq!(
            decode_html_charset(&out, "text/html; charset=utf-8").unwrap(),
            html_utf8
        );

        // Deflate (zlib)
        let mut zl = ZlibEncoder::new(Vec::new(), Compression::default());
        zl.write_all(html_utf8.as_bytes()).unwrap();
        let zl_bytes = zl.finish().unwrap();
        let out = decompress_bounded(&zl_bytes, "deflate").unwrap();
        assert_eq!(decode_html_charset(&out, "text/html").unwrap(), html_utf8);

        // Brotli explicitly rejected in Phase 1A
        assert!(
            decompress_bounded(b"fake-br", "br")
                .unwrap_err()
                .contains("不支持")
        );

        // Zip bomb ratio guard (single-member)
        let zeros = vec![b'a'; 512 * 1024];
        let mut bomb = GzEncoder::new(Vec::new(), Compression::best());
        bomb.write_all(&zeros).unwrap();
        let bomb_bytes = bomb.finish().unwrap();
        assert!(bomb_bytes.len() < 4096);
        assert!(
            decompress_bounded(&bomb_bytes, "gzip")
                .unwrap_err()
                .contains("压缩比")
        );

        // P2-03: Multi-member gzip bomb where a tiny ~500-byte bomb first member
        // (~160 KiB output, ratio > 300x) is followed immediately by a 24 KiB
        // incompressible trailing member (which previously fooled read::MultiGzDecoder's
        // internal 32 KiB BufReader into prefetching both members and hiding the ratio!).
        let bomb1_plain = vec![b'z'; 160 * 1024];
        let mut gz1 = GzEncoder::new(Vec::new(), Compression::best());
        gz1.write_all(&bomb1_plain).unwrap();
        let mut multi_bomb = gz1.finish().unwrap();
        assert!(multi_bomb.len() < 1024);
        let pseudo_random: Vec<u8> = (0u32..24 * 1024)
            .map(|i| ((i.wrapping_mul(2654435761)) >> 24) as u8)
            .collect();
        let mut gz2 = GzEncoder::new(Vec::new(), Compression::none());
        gz2.write_all(&pseudo_random).unwrap();
        multi_bomb.extend_from_slice(&gz2.finish().unwrap());
        assert!(multi_bomb.len() > 24 * 1024);
        assert!(
            decompress_bounded(&multi_bomb, "gzip")
                .unwrap_err()
                .contains("压缩比"),
            "buffered multi-member gzip bomb must be rejected by true consumed-byte ratio"
        );

        // P1-07: Long opaque lowercase token & embedded URL sanitization
        let opaque_lower =
            Page::from_result("https://app.example.org/invite/qvrkzmnbxwplstgyhjfduacn?a=1")
                .unwrap();
        assert_eq!(
            opaque_lower.display_url(),
            "https://app.example.org/invite/[redacted]"
        );
        let natural = Page::from_result("https://docs.example.org/internationalization").unwrap();
        assert_eq!(
            natural.display_url(),
            "https://docs.example.org/internationalization"
        );
        let raw_text = "详见 https://news.example.org/invite/qvrkzmnbxwplstgyhjfduacn?token=abc#sec1 与 https://example.org/post?k=v。";
        let sanitized = sanitize_embedded_urls(raw_text);
        assert_eq!(
            sanitized,
            "详见 https://news.example.org/invite/[redacted] 与 https://example.org/post。"
        );

        // GBK & GB18030 (header + meta sniffing)
        let (gbk_bytes, _, _) = encoding_rs::GBK.encode(html_utf8);
        assert_eq!(
            decode_html_charset(&gbk_bytes, "text/html; charset=gbk").unwrap(),
            html_utf8
        );
        let gb18030_html = "<html><head><meta charset=\"gb18030\"><title>金融时报</title></head><main>沪深两市午盘播报：科技板块领涨。</main></html>";
        let (gb18030_bytes, _, _) = encoding_rs::GB18030.encode(gb18030_html);
        assert_eq!(
            decode_html_charset(&gb18030_bytes, "text/html").unwrap(),
            gb18030_html
        );

        // Non-HTML rejected
        assert!(decode_html_charset(b"{}", "application/json").is_err());

        // Post-charset UTF-8 byte ceiling (2.5 MiB)
        let huge_gbk = "中".repeat(1_000_000); // 2 MB in GBK, 3 MB in UTF-8!
        let (huge_gbk_bytes, _, _) = encoding_rs::GBK.encode(&huge_gbk);
        assert!(huge_gbk_bytes.len() <= MAX_DECOMPRESSED_BYTES);
        assert!(decode_html_charset(&huge_gbk_bytes, "text/html; charset=gbk").is_err());
    }

    #[test]
    fn rejects_untrusted_targets_masks_display_url_and_preserves_trailing_slash() {
        let p = Page::from_result("https://example.org/post/").unwrap();
        assert_eq!(p.path(), "/post/");
        assert_eq!(p.display_url(), "https://example.org/post/");

        // Controlled public query accepted for execution, stripped in display_url.
        let with_query = Page::from_result(
            "https://news.example.org/article/a1b2c3d4e5f67890abcdef1234567890?id=42&lang=zh",
        )
        .unwrap();
        assert_eq!(
            with_query.execution_url(),
            "https://news.example.org/article/a1b2c3d4e5f67890abcdef1234567890?id=42&lang=zh"
        );
        assert_eq!(
            with_query.display_url(),
            "https://news.example.org/article/[redacted]"
        );

        for url in [
            "http://example.org/post",
            "https://127.0.0.1/",
            "https://example.org@site.com/",
            "https://test.internal/x",
            "https://secret.local/a",
            "https://example.org:8000/",
            "https://example.org/a?token=x",
            "https://example.org/a?api_key=123",
            "https://example.org/../a",
            "https://example.org/%2fabc",
            "https://example.org//a",
            "https://example.org/a#foo",
            "https://localhost/",
        ] {
            assert!(Page::from_result(url).is_none(), "{url}");
        }
        assert_eq!(
            Page::search("A&B 中文").path(),
            "/html/?q=A%26B+%E4%B8%AD%E6%96%87"
        );
    }

    #[test]
    fn research_dns_defaults_to_strict_public_and_opt_in_proxy_compat() {
        let synthetic = "198.18.1.100:443".parse().unwrap();
        let public = "8.8.8.8:443".parse().unwrap();
        let private = "10.0.0.1:443".parse().unwrap();
        // Default strict public rejects 198.18.0.0/15 and mixed sets.
        assert_eq!(
            transport::resolve_research_policy_for_test(vec![synthetic], false),
            Err(transport::ConnectError::NonPublic)
        );
        assert_eq!(
            transport::resolve_research_policy_for_test(vec![public, private], false),
            Err(transport::ConnectError::NonPublic)
        );
        assert_eq!(
            transport::resolve_research_policy_for_test(vec![public], false),
            Ok(vec![public])
        );
        // Opt-in proxy_compat allows exclusively synthetic 198.18/19.x.x:443,
        // still rejecting mixed public+private or private.
        assert_eq!(
            transport::resolve_research_policy_for_test(vec![synthetic], true),
            Ok(vec![synthetic])
        );
        assert_eq!(
            transport::resolve_research_policy_for_test(vec![public, private], true),
            Err(transport::ConnectError::NonPublic)
        );
    }

    #[test]
    #[ignore = "explicit public web smoke test using a synthetic programming language query"]
    fn live_public_search_and_source_read() {
        let cancel = AtomicBool::new(false);
        let endpoint = inference::Endpoint::local("http://127.0.0.1:1234/v1", "").unwrap();
        let fetched = Page::search("rust programming language")
            .fetch(false, &cancel, &endpoint)
            .unwrap();
        let (_, source) = Page::candidates(&fetched.html)
            .find(|(_, p)| p.host() == "rust-lang.org" && p.path() == "/")
            .expect("official Rust project homepage in results");
        let article = source.fetch(false, &cancel, &endpoint).unwrap();
        let (title, text) = super::super::html::article(&article.html).unwrap();
        assert!(title.contains("Rust") && text.len() > 100);
    }

    #[test]
    #[ignore = "explicit public web smoke test for opt-in synthetic proxy (198.18.0.0/15) environments"]
    fn live_public_search_proxy_compat_opt_in() {
        let cancel = AtomicBool::new(false);
        let endpoint = inference::Endpoint::local("http://127.0.0.1:1234/v1", "").unwrap();
        let mut succeeded_providers = Vec::new();
        for provider in [SearchProvider::Bing, SearchProvider::DuckDuckGo] {
            let search = Page::search_with(provider, "rust programming language");
            let fetched = search
                .fetch(true, &cancel, &endpoint)
                .unwrap_or_else(|e| panic!("provider {} search failed: {e}", provider.id()));
            let candidates: Vec<_> = Page::candidates_for(provider, &fetched.html).collect();
            eprintln!(
                "[live smoke] provider={} status=ok html_bytes={} candidates={}",
                provider.id(),
                fetched.html.len(),
                candidates.len()
            );
            let (title, source) = candidates
                .first()
                .unwrap_or_else(|| panic!("provider {} returned 0 candidates", provider.id()));
            eprintln!(
                "[live smoke] provider={} top_candidate title={:?} display_url={}",
                provider.id(),
                title,
                source.display_url()
            );
            let article = source
                .fetch(true, &cancel, &endpoint)
                .unwrap_or_else(|e| panic!("provider {} source read failed: {e}", provider.id()));
            let (page_title, text, published) =
                super::super::html::article_with_meta(&article.html)
                    .unwrap_or_else(|| panic!("provider {} article parse failed", provider.id()));
            eprintln!(
                "[live smoke] provider={} read_ok final={} title={:?} text_len={} published={:?}",
                provider.id(),
                article.final_page.display_url(),
                page_title,
                text.len(),
                published
            );
            assert!(
                text.len() > 80,
                "provider {} returned too-short article",
                provider.id()
            );
            succeeded_providers.push(provider.id());
        }
        assert_eq!(succeeded_providers, ["bing", "duckduckgo"]);
    }
}
