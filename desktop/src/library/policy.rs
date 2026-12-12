//! Mirror the protected path classes in security/protected-paths.ts and the
//! credential indicators in threads/distill.ts. Skip a whole match, including
//! its title, so search cannot disclose the location of a rejected secret.
use std::path::Path;

pub(crate) fn root(path: &Path) -> Option<&str> {
    selected(path, false)
}

pub(super) fn legacy_root(path: &Path) -> Option<&str> {
    selected(path, true)
}

fn selected(path: &Path, legacy: bool) -> Option<&str> {
    let raw = path.to_str()?.trim_end_matches('/');
    if !raw.starts_with('/') {
        return None;
    }
    let mut parts = raw[1..].split('/').rev();
    let leaf = parts.next()?;
    // The only dot-directory exception is the explicitly selected Companion
    // root itself, or its direct parent when picking one of its resource roots.
    if !visible(leaf) && !(legacy && leaf == ".cmspark-agent") {
        return None;
    }
    if let Some(parent) = parts.next()
        && !visible(parent)
        && !(legacy
            && parent == ".cmspark-agent"
            && matches!(leaf, "knowledge" | "skills" | "builtin-skills"))
    {
        return None;
    }
    if !parts.all(visible) {
        return None;
    }
    let lower = raw.to_lowercase();
    let root = Path::new(&lower);
    if [
        "/users",
        "/export/home",
        "/home",
        "/private",
        "/private/var",
        "/volumes",
        "/library",
        "/applications",
        "/opt",
        "/private/tmp",
    ]
    .contains(&lower.as_str())
        || [
            "/etc",
            "/usr",
            "/bin",
            "/sbin",
            "/boot",
            "/proc",
            "/sys",
            "/dev",
            "/root",
            "/system",
            "/library/keychains",
            "/library/mail",
            "/private/etc",
            "/private/var/db",
            "/private/var/root",
            "/private/var/run",
            "/var/root",
            "/var/run",
            "/cores",
        ]
        .iter()
        .any(|p| root.starts_with(p))
        || std::env::home_dir()
            .is_some_and(|p| p.to_str().is_some_and(|s| s.to_lowercase() == lower))
    {
        return None;
    }
    path.file_name()?.to_str()
}

pub(super) fn visible(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') || name.trim() != name
        || name.contains(['/', '\\', ':'])
        || name.chars().any(|ch| ch.is_control() || matches!(ch, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')) {
        return false;
    }
    let name = name.to_lowercase();
    let folded = name.replace(['-', '_', ' ', '.'], "");
    !matches!(
        name.as_str(),
        "mail"
            | "keychains"
            | "application support"
            | "containers"
            | "group containers"
            | "node_modules"
            | "appdata"
            | "gnupg"
            | "openssh"
            | "cookies"
    ) && !name.ends_with(".app")
        && !name.split(['.', '-', '_', ' ']).any(|s| {
            matches!(
                s,
                "env" | "pem" | "p12" | "pfx" | "key" | "netrc" | "npmrc" | "auth" | "ssh"
            )
        })
        && ![
            "password",
            "credential",
            "secret",
            "token",
            "keychain",
            "idrsa",
            "iddsa",
            "ided25519",
            "idecdsa",
            "privatekey",
            "apikey",
            "密码",
            "密钥",
            "口令",
            "凭证",
            "令牌",
        ]
        .iter()
        .any(|s| folded.contains(s))
        && !sensitive(&name)
}

// Only the direct child of the legacy sites bucket can be a .app domain.
// All ordinary protected/hidden name checks still apply to its host labels.
pub(super) fn app_domain(name: &str) -> bool {
    let Some(host) = name.strip_suffix(".app") else {
        return false;
    };
    name.len() <= 253
        && visible(host)
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

pub(super) fn document(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        matches!(ext.to_ascii_lowercase().as_str(), "txt" | "md" | "markdown")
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
