//! Mirror the protected path classes in security/protected-paths.ts and the
//! credential indicators in threads/distill.ts. Skip a whole match, including
//! its title, so search cannot disclose the location of a rejected secret.
use std::path::Path;

#[cfg(unix)]
pub(crate) fn root(path: &Path) -> Option<&str> {
    selected(path, false)
}

#[cfg(windows)]
pub(crate) fn root(path: &Path) -> Option<&str> {
    selected(path, false)
}

#[cfg(windows)]
fn selected(path: &Path, legacy: bool) -> Option<&str> {
    use std::path::{Component, Prefix};
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return None;
    };
    if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        || parts.next() != Some(Component::RootDir)
    {
        return None;
    }
    let mut names = Vec::new();
    for part in parts {
        let Component::Normal(name) = part else {
            return None;
        };
        let name = name.to_str()?;
        if !super::directory::component(name) {
            return None;
        }
        names.push(name);
    }
    for (i, name) in names.iter().enumerate() {
        let explicit_legacy = legacy
            && *name == ".cmspark-agent"
            && matches!(
                &names[i + 1..],
                [] | ["knowledge" | "skills" | "builtin-skills"]
            );
        if !explicit_legacy && !visible(name) {
            return None;
        }
    }
    let base = names.first()?.to_lowercase();
    if matches!(
        base.as_str(),
        "windows"
            | "program files"
            | "program files (x86)"
            | "programdata"
            | "recovery"
            | "system volume information"
            | "$recycle.bin"
    ) || base == "users" && names.len() <= 2
        || std::env::home_dir()
            .and_then(|p| p.canonicalize().ok())
            .is_some_and(|home| home == path)
    {
        return None;
    }
    names.last().copied()
}

pub(crate) fn legacy_root(path: &Path) -> Option<&str> {
    selected(path, true)
}

#[cfg(unix)]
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

pub(crate) fn visible(name: &str) -> bool {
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

mod sensitive;
pub(crate) use sensitive::{product_codes, sensitive};
