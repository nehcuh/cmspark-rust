//! The CLI search index supplies only a GitHub repository and a candidate slug.
//! Resolve a regular SKILL.md in the repository tree, then fetch that exact blob.
//! Never follow response URLs, symlinks, git submodules or supporting files.
use super::{Entry, INVALID, Offer, Result, read, skills};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::digest::{Context, SHA1_FOR_LEGACY_USE_ONLY};
use serde::Deserialize;
use std::{collections::HashSet, sync::atomic::AtomicBool};

#[derive(Clone)]
pub(crate) struct Skill {
    pub(super) name: String,
    pub(super) repo: String,
    pub(super) path: String,
    sha: Option<String>,
}
#[derive(Deserialize)]
struct Hits {
    skills: Vec<Hit>,
}
#[derive(Deserialize)]
struct Hit {
    source: String,
    #[serde(rename = "skillId")]
    id: String,
}
#[derive(Deserialize)]
struct Tree {
    truncated: bool,
    tree: Vec<Node>,
}
#[derive(Deserialize)]
struct Node {
    path: String,
    mode: String,
    #[serde(rename = "type")]
    kind: String,
    size: Option<usize>,
    sha: String,
}
#[derive(Deserialize)]
struct Blob {
    sha: String,
    encoding: String,
    content: String,
}
const MAX_SKILL: usize = 32 * 1024;

fn identifier(text: &str) -> bool {
    (1..=100).contains(&text.len())
        && !text.starts_with('.')
        && !text.ends_with('.')
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        && skills::passive(text)
}

pub(super) fn valid_repo(text: &str) -> bool {
    text.split_once('/').is_some_and(|(owner, repo)| {
        identifier(owner)
            && identifier(repo)
            && owner.len() <= 39
            && owner
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    })
}

pub(super) fn search(term: &str, cancel: &AtomicBool) -> Result<Vec<Offer>> {
    if term.chars().count() < 2 {
        return Err("请输入至少两个字，如 writing 或 design，或切换到 GitHub 仓库浏览。".into());
    }
    // Compatibility with the public search used by vercel-labs/skills' CLI.
    // This is not the authenticated /api/v1 service.
    let data = read(
        "https://skills.sh/api/search",
        &[("q", term), ("limit", "24")],
        256 * 1024,
        cancel,
    )?;
    parse_hits(&data)
}

pub(super) fn parse_hits(data: &[u8]) -> Result<Vec<Offer>> {
    let rows: Hits = serde_json::from_slice(data).map_err(|_| INVALID)?;
    let mut known = HashSet::new();
    Ok(rows
        .skills
        .into_iter()
        .take(24)
        .filter_map(|hit| {
            if !valid_repo(&hit.source)
                || !identifier(&hit.id)
                || !known.insert((hit.source.clone(), hit.id.clone()))
            {
                return None;
            }
            Some(Offer::Skill(Skill {
                name: hit.id,
                repo: hit.source,
                path: String::new(),
                sha: None,
            }))
        })
        .collect())
}

fn tree(repo: &str, cancel: &AtomicBool) -> Result<Vec<Skill>> {
    if !valid_repo(repo) {
        return Err(INVALID.into());
    }
    let data = read(
        &format!("https://api.github.com/repos/{repo}/git/trees/HEAD"),
        &[("recursive", "1")],
        4 * 1024 * 1024,
        cancel,
    )?;
    parse_tree(repo, &data)
}

pub(super) fn parse_tree(repo: &str, data: &[u8]) -> Result<Vec<Skill>> {
    let tree: Tree = serde_json::from_slice(data).map_err(|_| INVALID)?;
    if tree.truncated || tree.tree.len() > 25_000 {
        return Err("仓库目录过大，无法完整核对。请选择较小的仓库。".into());
    }
    Ok(tree
        .tree
        .into_iter()
        .filter_map(|node| {
            if node.mode != "100644"
                || node.kind != "blob"
                || !node.size.is_some_and(|n| (1..=MAX_SKILL).contains(&n))
                || node.sha.len() != 40
                || !node.sha.bytes().all(|b| b.is_ascii_hexdigit())
                || node.path.len() > 256
                || node.path.rsplit('/').next()? != "SKILL.md"
                || !node.path.split('/').all(identifier)
            {
                return None;
            }
            let name = node
                .path
                .rsplit('/')
                .nth(1)
                .unwrap_or(repo.rsplit('/').next()?);
            Some(Skill {
                name: name.into(),
                repo: repo.into(),
                path: node.path,
                sha: Some(node.sha),
            })
        })
        .collect())
}

pub(super) fn browse(repo: &str, term: &str, cancel: &AtomicBool) -> Result<Vec<Offer>> {
    let term = term.to_lowercase();
    Ok(tree(repo, cancel)?
        .into_iter()
        .filter(|item| {
            item.path.to_ascii_lowercase().contains(&term)
                || item.name.to_ascii_lowercase().contains(&term)
        })
        .take(50)
        .map(Offer::Skill)
        .collect())
}

impl Skill {
    pub(super) fn preview(self, cancel: &AtomicBool) -> Result<(Entry, String)> {
        let skill = if self.sha.is_some() {
            self
        } else {
            let mut matches = tree(&self.repo, cancel)?
                .into_iter()
                .filter(|item| item.name.eq_ignore_ascii_case(&self.name));
            let first=matches.next().ok_or("仓库中未找到同名的普通 SKILL.md，可能已移动或超过 32 KiB。可改用 GitHub 仓库浏览。")?;
            if matches.next().is_some() {
                return Err("仓库中存在多个同名技能，请改用 GitHub 仓库浏览并核对目录。".into());
            }
            first
        };
        let sha = skill.sha.as_deref().ok_or(INVALID)?;
        let data = read(
            &format!(
                "https://api.github.com/repos/{}/git/blobs/{sha}",
                skill.repo
            ),
            &[],
            64 * 1024,
            cancel,
        )?;
        let entry = parse_blob(sha, &data)?;
        let origin = format!("GitHub · {}\n{} · {}", skill.repo, skill.path, &sha[..12]);
        Ok((entry, origin))
    }
}

pub(super) fn parse_blob(sha: &str, data: &[u8]) -> Result<Entry> {
    let blob: Blob = serde_json::from_slice(data).map_err(|_| INVALID)?;
    if blob.encoding != "base64" || blob.sha != sha {
        return Err(INVALID.into());
    }
    let raw = STANDARD
        .decode(blob.content.replace('\n', ""))
        .map_err(|_| INVALID)?;
    // Git blob identity only; TLS authenticates the GitHub origin.
    let mut digest = Context::new(&SHA1_FOR_LEGACY_USE_ONLY);
    digest.update(format!("blob {}\0", raw.len()).as_bytes());
    digest.update(&raw);
    if raw.len() > MAX_SKILL || hex::encode(digest.finish()) != sha {
        return Err("文件标识、大小与目录不符，未导入。".into());
    }
    let raw = String::from_utf8(raw).map_err(|_| INVALID)?;
    let (_, name, description) = skills::checked(&raw)
        .ok_or("此技能含脚本、敏感内容或不支持的格式。仅可安装纯文本 SKILL.md，未保存。")?;
    Ok(Entry::skill("GitHub", name, description, raw))
}
