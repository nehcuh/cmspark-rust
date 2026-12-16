//! Third-party listings are untrusted hints. Searching never connects to an
//! advertised service. Only a separately reviewed snapshot can reach the hub.
use super::{Entry, catalog, skills};
use crate::{Entity, InputState, Result, Store, Subscription, transport};
use std::sync::atomic::AtomicBool;
use url::form_urlencoded::Serializer;

mod registry;
mod repository;
#[cfg(test)]
mod tests;

pub(crate) const REGISTRY: &str = "https://registry.modelcontextprotocol.io/v0.1/servers";
pub(crate) const MCP_SO: &str = "mcp.so";
pub(crate) const SKILLS: &str = "skills.sh";
pub(crate) const EXAMPLE: &str = "anthropics/skills";
const INVALID: &str = "目录响应格式不兼容，请核对来源。";

pub(crate) struct Market {
    pub(crate) edit_source: bool,
    pub(crate) source: Entity<InputState>,
    pub(crate) query: Entity<InputState>,
    pub(crate) _changes: Vec<Subscription>,
    pub(crate) offers: Vec<Offer>,
    pub(crate) origin: Option<String>,
}

#[derive(Clone)]
pub(crate) enum Offer {
    Service {
        publisher: String,
        entry: Entry,
    },
    // A registry can describe a local package but cannot choose the executable,
    // arguments, environment or working directory of a connection.
    Npm {
        publisher: String,
        identifier: String,
        version: String,
        description: String,
    },
    Skill(repository::Skill),
}

impl Offer {
    pub(crate) fn card(&self) -> (&str, &str, &str) {
        match self {
            Self::Service { publisher, entry } => {
                let super::Kind::Mcp(crate::execution::profile::Target::HttpsOrLoopback { url }, _) =
                    &entry.kind
                else {
                    unreachable!()
                };
                (publisher, url, &entry.description)
            }
            Self::Npm {
                publisher,
                identifier,
                description,
                ..
            } => (identifier, publisher, description),
            Self::Skill(skill) => (&skill.name, &skill.repo, &skill.path),
        }
    }

    pub(crate) fn preview(self, cancel: &AtomicBool) -> Result<(Entry, String)> {
        match self {
            Self::Service { publisher, entry } => Ok((entry, publisher)),
            Self::Npm { .. } => Err("请从本机选择已安装的程序，核对启动参数和工作目录。".into()),
            Self::Skill(skill) => skill.preview(cancel),
        }
    }
}

pub(crate) fn key(skill: bool) -> &'static str {
    if skill {
        "hub-skill-source-v1"
    } else {
        "hub-mcp-source-v1"
    }
}

pub(crate) fn default_source(skill: bool) -> &'static str {
    if skill { SKILLS } else { REGISTRY }
}

pub(crate) fn saved(db: &Store, skill: bool) -> String {
    db.get(key(skill))
        .ok()
        .flatten()
        .and_then(|text| source(skill, &text).ok())
        .unwrap_or_else(|| default_source(skill).into())
}

// Persist only validated public source identifiers. Never store queries, tokens,
// arbitrary URLs from results, or authorization headers.
pub(crate) fn source(skill: bool, text: &str) -> Result<String> {
    let text = text.trim().strip_suffix('/').unwrap_or(text.trim());
    if skill {
        if matches!(text, SKILLS | "https://skills.sh" | "https://www.skills.sh") {
            return Ok(SKILLS.into());
        }
        let repo = text.strip_prefix("https://github.com/").unwrap_or(text);
        if repository::valid_repo(repo) {
            return Ok(repo.into());
        }
        return Err("请输入 skills.sh 或 GitHub 公开仓库，如 anthropics/skills。".into());
    }
    if matches!(
        text,
        MCP_SO | "https://mcp.so" | "https://mcp.so/remote-servers"
    ) {
        return Ok(MCP_SO.into());
    }
    if text.len() <= 256 && text.ends_with("/v0.1/servers") && public_https(text) {
        Ok(text.into())
    } else {
        Err("请输入兼容 Registry 的完整 HTTPS 地址，结尾为 /v0.1/servers。".into())
    }
}

fn public_https(text: &str) -> bool {
    transport::https_destination(text).is_some_and(|(_, authority, _)| {
        !authority.contains(':')
            && authority == authority.to_ascii_lowercase()
            && skills::passive(text)
    })
}

fn read(
    url: &str,
    pairs: &[(&str, &str)],
    limit: usize,
    cancel: &AtomicBool,
) -> Result<hyper::body::Bytes> {
    let (target, _, path) = transport::https_destination(url).ok_or(INVALID)?;
    let mut path = format!("/{path}");
    if !pairs.is_empty() {
        path.push('?');
        path.push_str(
            &Serializer::new(String::new())
                .extend_pairs(pairs.iter().copied())
                .finish(),
        );
    }
    catalog::download(target, &path, limit, false, cancel)
}

pub(crate) fn is_endpoint(term: &str) -> bool {
    term.trim().starts_with("https://") || term.trim().starts_with('{')
}

fn package_part(part: &str) -> bool {
    part.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && !part.ends_with('.')
        && !part.contains("..")
        && part
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b))
}

pub(crate) fn scoped_package(term: &str) -> Option<&str> {
    let (scope, name) = term.strip_prefix('@')?.split_once('/')?;
    (term.len() <= 80 && package_part(scope) && package_part(name) && skills::passive(term))
        .then_some(name)
}

fn local_input(term: &str) -> bool {
    let lower = term.to_ascii_lowercase();
    let mut words = lower.split_ascii_whitespace();
    matches!(
        (words.next(), words.next()),
        (
            Some("npm" | "pnpm" | "yarn" | "bun"),
            Some("install" | "i" | "add" | "exec" | "dlx")
        ) | (Some("pip" | "pip3" | "pipx"), Some("install"))
            | (Some("npx" | "bunx" | "uvx"), Some(_))
    ) || term
        .split_ascii_whitespace()
        .any(|word| word.starts_with('/'))
}

// The registry searches server names. Keep the full npm identifier here for
// exact matching against packages in the response, never for the network query.
fn keywords(skill: bool, term: &str) -> Result<(&str, Option<&str>)> {
    if !skill && let Some(name) = scoped_package(term) {
        return Ok((name, Some(term)));
    }
    if term.chars().count() > 80
        || (!skill && local_input(term))
        || !term
            .chars()
            .all(|c| c.is_alphanumeric() || " -_./".contains(c))
        || !skills::passive(term)
    {
        return Err("请输入最多 80 字的公开关键词，不要填密钥、命令或私有地址。".into());
    }
    Ok((term, None))
}

pub(crate) fn search(
    skill: bool,
    raw: &str,
    term: &str,
    cancel: &AtomicBool,
) -> Result<Vec<Offer>> {
    let term = term.trim();
    // Never send pasted endpoints, snippets or provider settings to a search service.
    if !skill && is_endpoint(term) {
        return registry::pasted(term).map(|item| vec![item]);
    }
    let source = source(skill, raw)?;
    let (keyword, exact) = keywords(skill, term)?;
    if !skill && source == MCP_SO {
        Err("请先打开 mcp.so，复制 HTTPS 服务地址或一条 mcpServers 配置到此处。".into())
    } else if !skill {
        registry::search(&source, keyword, exact, cancel)
    } else if source == SKILLS {
        repository::search(term, cancel)
    } else {
        repository::browse(&source, term, cancel)
    }
}
