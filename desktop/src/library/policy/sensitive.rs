/// Credentials used by the desktop pairing handshake and outbound MCP.
/// Match the whole key wherever it occurs, including beside CJK text. Never
/// depend on nearby labels such as "token", punctuation or word boundaries.
pub(crate) fn product_codes(text: &str) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    const PAIR: &[u8] = b"cmspark-rust-v1.";
    const MCP: &[u8] = b"cmg_";
    text.match_indices(['c', 'C'])
        .filter_map(move |(start, _)| {
            let bytes = &text.as_bytes()[start..];
            let pairing = bytes
                .get(..PAIR.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(PAIR));
            let prefix = if pairing {
                PAIR.len()
            } else if bytes
                .get(..MCP.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(MCP))
            {
                MCP.len()
            } else {
                return None;
            };
            let mut end = prefix + 64;
            if !bytes.get(prefix..end)?.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            // Mask a numeric port even if a copied code has an invalid port.
            // A malformed suffix does not make the preceding key public.
            if pairing && bytes.get(end) == Some(&b'.') {
                let digits = bytes[end + 1..]
                    .iter()
                    .take_while(|b| b.is_ascii_digit())
                    .count();
                if digits > 0 {
                    end += 1 + digits;
                }
            }
            Some(start..start + end)
        })
}

// Allow numeric limits and standard tokenizer IDs only. Generic *_token
// settings (including numeric session/access tokens) remain private.
fn numeric_limit(prefix: &str, rest: &str) -> bool {
    let Some(before) = [
        "max_", "bos_", "eos_", "pad_", "unk_", "sep_", "cls_", "mask_",
    ]
    .iter()
    .find_map(|key| prefix.strip_suffix(key)) else {
        return false;
    };
    if before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-')) {
        return false;
    }
    let value = rest[1..].trim_start();
    let n = value.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=9).contains(&n) {
        return false;
    }
    let suffix = value[n..].trim_start_matches([' ', '\t']);
    suffix.is_empty() || suffix.starts_with([',', '}', ']', '\r', '\n'])
}

fn bearer_value(prefix: &str, rest: &str) -> bool {
    if prefix.ends_with(|ch: char| ch.is_ascii_alphanumeric() || ch == '_')
        || !rest.starts_with(char::is_whitespace)
    {
        return false;
    }
    let value = rest.trim_start();
    let unquoted = value.trim_start_matches(['"', '\'', '\x60']);
    let token = unquoted
        .split(|ch: char| {
            !(ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~' | '+' | '/' | '='))
        })
        .next()
        .unwrap_or_default();
    if token.is_empty() {
        return false;
    }
    // Short tokens are valid too. Exempt prose words only when they stand
    // alone outside an assignment, header, quote or a folded credential.
    let prose = matches!(token, "of" | "token" | "auth" | "authentication" | "tokens")
        && value == unquoted
        && !prefix
            .trim_end()
            .ends_with([':', '=', '：', '"', '\'', '\x60'])
        && !rest[..rest.len() - value.len()].contains(['\r', '\n'])
        && !value[token.len()..]
            .trim_start()
            .starts_with(['=', ':', '：']);
    !prose
}

// The caller already holds a lowercase search copy. Compare literal markers
// without executing regular expressions from user input.
pub(crate) fn sensitive(text: &str) -> bool {
    if product_codes(text).next().is_some()
        || text.contains("-----begin ") && text.contains("private key-----")
        || text
            .match_indices("bearer")
            .any(|(i, _)| bearer_value(&text[..i], &text[i + 6..]))
    {
        return true;
    }
    for (prefix, width) in [
        ("sk-", 8),
        ("ghp_", 20),
        ("github_pat_", 20),
        ("akia", 16),
        ("xoxb-", 8),
        ("xoxa-", 8),
        ("xoxp-", 8),
        ("xoxr-", 8),
        ("xoxs-", 8),
    ] {
        if text.match_indices(prefix).any(|(i, _)| {
            text.as_bytes()[i + prefix.len()..]
                .get(..width)
                .is_some_and(|bytes| {
                    bytes
                        .iter()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                })
        }) {
            return true;
        }
    }
    for field in [
        "api_key",
        "authorization",
        "api-key",
        "apikey",
        "password",
        "passwd",
        "secret",
        "token",
        "secret_key",
        "cookie",
        "密码",
        "密钥",
        "口令",
    ] {
        if text.match_indices(field).any(|(i, _)| {
            let rest = text[i + field.len()..]
                .trim_start_matches(['"', '\''])
                .trim_start();
            rest.starts_with(['=', ':', '：'])
                && !(field == "token"
                    && rest.starts_with(['=', ':'])
                    && numeric_limit(&text[..i], rest))
                && rest.chars().skip(1).any(|c| !c.is_whitespace())
        }) {
            return true;
        }
    }
    false
}
