//! Local skills are snapshots of inert Markdown. Discovery never searches
//! projects, follows references, or loads companion code and assets.
use super::Entry;
use crate::{
    Result, Store,
    library::{
        directory::{Listing, Root},
        policy,
    },
    store::host_resources::import::Prepared,
};
use regex::{Regex, RegexSet};
use std::{fs::File, io::Read, path::Path, sync::LazyLock};
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

const MAX_BYTES: usize = 32 * 1024;
const SOURCES: [(&str, &str); 3] = [
    ("Claude Code", ".claude/skills"),
    ("Codex", ".codex/skills"),
    ("Agents", ".agents/skills"),
];

pub(super) fn discover(home: &Path) -> Vec<Entry> {
    let mut found = Vec::new();
    for (source, relative) in SOURCES {
        let path = home.join(relative);
        let Ok(root) = Root::open(&path) else {
            continue;
        };
        let Ok(mut list) = Listing::new(&root.directory) else {
            continue;
        };
        let start = found.len();
        let mut remaining = 1024 * 1024;
        for _ in 0..256 {
            if found.len() - start >= 48 || remaining == 0 {
                break;
            }
            let Ok(Some(entry)) = list.next() else { break };
            if !entry.name.to_str().is_ok_and(policy::visible) {
                continue;
            }
            let Some(child) = entry.inspect(&root.directory).filter(|c| c.is_directory()) else {
                continue;
            };
            let Some(folder) = child.open(&root.directory) else {
                continue;
            };
            if let Some(skill) = manifest(source, &folder, &mut remaining)
                && child.unchanged(&root.directory, &folder)
            {
                found.push(skill);
            }
        }
        if !root.unchanged(&path) {
            found.truncate(start);
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name).then(a.source.cmp(b.source)));
    found
}

fn manifest(source: &'static str, folder: &File, remaining: &mut usize) -> Option<Entry> {
    let mut files = Listing::new(folder).ok()?;
    for _ in 0..64 {
        let item = files.next().ok()??;
        if item.name.as_bytes() != b"SKILL.md" {
            continue;
        }
        let child = item.inspect(folder)?;
        let size = child.size();
        if child.is_directory() || !(1..=MAX_BYTES).contains(&size) {
            return None;
        }
        *remaining = remaining.checked_sub(size)?;
        let file = child.open(folder)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = file.metadata().ok()?;
            if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o7022 != 0 {
                return None;
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
            if (folder.metadata().ok()?.file_attributes() | file.metadata().ok()?.file_attributes())
                & FILE_ATTRIBUTE_HIDDEN
                != 0
            {
                return None;
            }
        }
        // Charge invalid input too. Never return a partial preview or re-open
        // the source at confirmation time.
        let mut raw = Zeroizing::new(String::with_capacity(size + 1));
        (&file)
            .take(size as u64 + 1)
            .read_to_string(&mut raw)
            .ok()?;
        if raw.len() != size || !child.unchanged(folder, &file) {
            return None;
        }
        let (_, name, description) = checked(&raw)?;
        return Some(Entry::skill(source, name, description, raw.to_string()));
    }
    None
}

// Public documentation references remain literal text. Only check syntax;
// no network calls, URL launching, Markdown rendering or link expansion.
pub(super) fn passive(text: &str) -> bool {
    static LINKS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"https://[^\s<>"'\x60\[\]()，。；、！？]+"#).unwrap());
    static BLOCKED: LazyLock<RegexSet> = LazyLock::new(|| {
        RegexSet::new([
        r"\p{Cf}|[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]|\r[^\n]|\r$",
        r"<!--|<\s*(?:script|iframe|object|embed|img|svg)\b|!\[",
        r"//|\b(?:https?|file|javascript|vbscript|mailto|command|vscode)\s*:|\bdata\s*:\s*[\w.+-]+/",
        r"(?m)(?:^|[\s\x22'\x60=(<])/[a-z0-9._-]+/|/(?:users|home|private|tmp|var|root|volumes|etc)/|[a-z]:[\\/]|\\\\|[~.]\.?[\\/]",
        r"\.(?:ssh|aws|gnupg|env|netrc|npmrc|claude|codex|agents)\b|%userprofile%|\$[{]?home\b",
        r"[\w.%+-]+@[\w.-]+\.[a-z]{2,}|\b(?:[0-9]{1,3}\.){3}[0-9]{1,3}\b",
        r"[a-z0-9_]{40,}|aiza[a-z0-9_-]{30,}|eyj[a-z0-9_-]{6,}\.[a-z0-9_-]+\.|(?:api[-_ ]?key|access[-_ ]?token|password|secret)\s+\S{6,}",
        r"(?m)^\s*(?:hooks|allowed-tools|command|scripts?|mcpservers|context|agent)\s*:|#!|\$\(|!\x60",
        r"(?m)^\s*(?:\x60{3,}|~{3,})\s*(?:bash|sh|zsh|fish|shell|py(?:thon)?[0-9.]*|js|javascript|ps1|powershell|cmd|node|php|ruby|perl)\b",
        r"\.(?:py|sh|zsh|bash|ps1|bat|cmd|exe|js|mjs|cjs|vbs|rb|pl)\b|(?:^|[\s\x60])(?:curl|wget|sudo|npx|bash|zsh|powershell)\s",
    ]).unwrap()
    });
    if text.len() > MAX_BYTES {
        return false;
    }
    let normalized = Zeroizing::new(text.nfkc().collect::<String>().to_lowercase());
    if policy::sensitive(&normalized) || BLOCKED.is_match(&normalized.replace("https://", "")) {
        return false;
    }
    LINKS.find_iter(&normalized).all(|item| {
        let href = item.as_str().trim_end_matches(['.', ',', ';', '!', '*']);
        let (base, fragment) = href.split_once('#').unwrap_or((href, ""));
        fragment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            && crate::transport::https_destination(base).is_some_and(|(_, host, _)| {
                !host.contains(':') && !host.ends_with(".internal") && !host.ends_with(".lan")
            })
    })
}

pub(super) fn checked(raw: &str) -> Option<(Prepared, String, String)> {
    if !passive(raw) {
        return None;
    }
    let prepared = Prepared::skill(raw.to_owned()).ok()?;
    let Prepared::Skill(doc) = &prepared else {
        return None;
    };
    let meta = &doc.meta;
    let name = meta["name"].as_str()?;
    let description = meta["description"].as_str()?;
    // Validate decoded scalars as well as the full text, e.g. JSON escapes
    // in a quoted YAML label. Only passive prompts can enter via the hub.
    if meta["type"] != "prompt_template"
        || !policy::visible(name)
        || ![
            name,
            description,
            meta["title"].as_str()?,
            meta["site"].as_str().unwrap_or(""),
        ]
        .into_iter()
        .all(passive)
        || !meta["tags"]
            .as_array()?
            .iter()
            .all(|tag| tag.as_str().is_some_and(passive))
    {
        return None;
    }
    let name = name.to_owned();
    let description = description.to_owned();
    Some((prepared, name, description))
}

pub(super) fn install(db: &Store, body: &str) -> Result<()> {
    let (prepared, name, _) = checked(body).ok_or("仅支持安全、完整的纯文本 SKILL.md。")?;
    if installed(db)?
        .iter()
        .any(|(saved, _)| saved.eq_ignore_ascii_case(&name))
    {
        return Err("工作区已存在同名技能。".into());
    }
    db.import_reviewed(prepared)?;
    Ok(())
}

pub(super) fn installed(db: &Store) -> Result<Vec<(String, String)>> {
    let reply = db.host_resources(&serde_json::json!({"type":"skill.list"}))?;
    let rows = reply.response["skills"]
        .as_array()
        .ok_or("无法读取技能列表。")?;
    Ok(rows
        .iter()
        .filter_map(|meta| {
            let name = meta["name"].as_str()?;
            let description = meta["description"].as_str()?;
            (policy::visible(name) && passive(name) && passive(description))
                .then(|| (name.to_owned(), description.to_owned()))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::{Kind, catalog};
    use std::{fs, path::PathBuf};

    const SAMPLE: &str = "---\nname: weekly\ndescription: 本周小结\n---\n# 周报\n> 先列**风险**，再列行动项。\n- [参考](https://docs.example.org/guide/weekly#steps)\n";

    fn write(home: &Path, relative: &str, body: impl AsRef<[u8]>) -> PathBuf {
        let folder = home.join(relative);
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("SKILL.md");
        fs::write(&path, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        path
    }

    #[test]
    fn three_sources_preview_entire_reviewed_snapshot_and_never_replace() {
        let temp = crate::store::private_test_dir();
        let home = temp.path().canonicalize().unwrap();
        let db = Store::memory();
        for (_, root) in SOURCES {
            let path = write(&home, &format!("{root}/local-name"), SAMPLE);
            fs::write(
                path.with_file_name("README.md"),
                "api_key=SHOULD_NOT_APPEAR",
            )
            .unwrap();
        }
        let found = discover(&home);
        assert_eq!(found.len(), 3);
        for (source, _) in SOURCES {
            assert!(found.iter().any(|e| e.source == source));
        }
        assert!(installed(&db).unwrap().is_empty());
        drop(temp);
        let Kind::Skill(reviewed) = &found[0].kind else {
            panic!()
        };
        assert_eq!(reviewed, SAMPLE);
        assert_eq!(found[0].name, "weekly");
        assert_eq!(found[0].description, "本周小结");
        install(&db, reviewed).unwrap();
        assert!(install(&db, &SAMPLE.replace("风险", "覆盖")).is_err());
        assert!(install(&db, &SAMPLE.replace("weekly", "WEEKLY")).is_err());
        assert_eq!(
            installed(&db).unwrap(),
            [("weekly".into(), "本周小结".into())]
        );
        assert_eq!(
            db.approved_skill("weekly").unwrap()["content"],
            crate::markdown::split(SAMPLE).unwrap().1
        );
    }

    #[test]
    fn bundled_skills_share_the_reviewed_store_import() {
        let db = Store::memory();
        let mut labels = Vec::new();
        for entry in catalog::bundled() {
            if let Kind::Skill(body) = entry.kind {
                install(&db, &body).unwrap();
                labels.push((entry.name, entry.description));
            }
        }
        assert!(!labels.is_empty());
        assert_eq!(installed(&db).unwrap(), labels);
    }

    #[test]
    fn unsafe_or_unbounded_text_is_skipped_and_cannot_bypass_by_installing_directly() {
        let db = Store::memory();
        let temp = crate::store::private_test_dir();
        let home = temp.path().canonicalize().unwrap();
        let mut rejected = vec![
            SAMPLE.replace("weekly", "../escape"),
            SAMPLE.replace("name:", "type: sub_agent\nname:"),
            SAMPLE.replace("name:", "type: tool_chain\nname:"),
            SAMPLE.replace("本周小结", r#""\u002fUsers\u002fhidden""#),
            SAMPLE.replace("name:", "hooks:\n  start: execute\nname:"),
            SAMPLE.to_owned() + &"a ".repeat(MAX_BYTES),
        ];
        for text in [
            "api_key = hidden",
            "Bearer demo",
            "ghp_0123456789abcdef01234567",
            "https://login:password@example.org/guide",
            "https://private.local/doc",
            "https://example.org/guide?key=personal",
            "http://intranet",
            "file:///tmp",
            "alice@example.org",
            "来自/Users/local/Documents",
            r"C:\Users\user",
            "~/notes",
            "\u{202e}hidden",
            "<!--hidden-->",
            "![image](proof.png)",
            "~~~bash\necho example\n~~~",
            "python scripts/run.py",
            "#!/bin/sh",
            "<script>demo</script>",
        ] {
            rejected.push(SAMPLE.to_owned() + text);
        }
        for (i, body) in rejected.iter().enumerate() {
            write(&home, &format!(".codex/skills/doc-{i}"), body);
            assert!(install(&db, body).is_err(), "failed case {i}");
        }
        write(&home, ".agents/skills/.system", SAMPLE);
        write(&home, ".agents/skills/group/nested", SAMPLE);
        write(&home, ".claude/skills/bytes", [0xff, 0x80]);
        write(&home, ".claude/skills/malformed", "no front matter");
        assert!(discover(&home).is_empty());
        assert!(installed(&db).unwrap().is_empty());
    }

    #[test]
    fn never_follows_links_in_any_component_or_multilink_files() {
        let temp = crate::store::private_test_dir();
        let home = temp.path().canonicalize().unwrap();
        let original = write(&home, "outside/skills/hidden", SAMPLE);
        let folder = home.join(".agents/skills/duplicate");
        fs::create_dir_all(&folder).unwrap();
        fs::hard_link(&original, folder.join("SKILL.md")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let path = write(&home, "outside/skills/allowed", SAMPLE);
            symlink(home.join("outside"), home.join(".claude")).unwrap();
            let local = home.join(".codex/skills/item");
            fs::create_dir_all(&local).unwrap();
            symlink(&path, local.join("SKILL.md")).unwrap();
            symlink(path.parent().unwrap(), local.with_file_name("linked")).unwrap();
            let writable = write(&home, ".agents/skills/writable", SAMPLE);
            fs::set_permissions(writable, fs::Permissions::from_mode(0o666)).unwrap();
        }
        assert!(discover(&home).is_empty());
    }
}
