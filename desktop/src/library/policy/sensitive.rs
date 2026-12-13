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
    if text.contains("-----begin ") && text.contains("private key-----")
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
