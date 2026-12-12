//! Match SkillEngine.loadKnowledgeTree/loadFromDir. A profile selection only
//! authorizes the three named roots. Never follow a path from metadata.
use super::{Document, Zeroizing, policy};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Workspace,
    Profile,
    Knowledge,
    Sites,
    Bucket(u8),
    Skills,
    Package,
}

impl Scope {
    pub fn selected(name: &str) -> Self {
        match name {
            "knowledge" => Self::Knowledge,
            "skills" | "builtin-skills" => Self::Skills,
            _ => Self::Profile,
        }
    }

    // Filter before stat/open, particularly for an original data directory.
    pub fn accepts(self, name: &str) -> bool {
        match self {
            Self::Profile => matches!(name, "knowledge" | "skills" | "builtin-skills"),
            Self::Knowledge => matches!(name, "global" | "sites"),
            Self::Package => name == "SKILL.md",
            _ => true,
        }
    }

    pub fn folder(self, name: &str) -> Option<Self> {
        match self {
            Self::Workspace => Some(self),
            Self::Profile if self.accepts(name) => Some(Self::selected(name)),
            Self::Knowledge if name == "sites" => Some(Self::Sites),
            Self::Knowledge if name == "global" => Some(Self::Bucket(0)),
            Self::Sites => Some(Self::Bucket(1)),
            Self::Bucket(depth) if depth < 6 => Some(Self::Bucket(depth + 1)),
            Self::Skills => Some(Self::Package),
            _ => None,
        }
    }

    pub fn document(self, name: &str) -> bool {
        match self {
            Self::Workspace => policy::document(name),
            Self::Sites | Self::Bucket(_) => {
                name != "_folder.md" && (name.ends_with(".md") || name.ends_with(".markdown"))
            }
            Self::Skills => name.ends_with(".md"),
            Self::Package => name == "SKILL.md",
            _ => false,
        }
    }
}

// Only display plain, bounded top-level labels. No YAML library, script
// engine, environment substitution, imports, commands or aliases are invoked.
fn label(raw: &str) -> Option<&str> {
    let value = raw.trim();
    let value = if value.starts_with(['\'', '"']) {
        let quote = value.chars().next()?;
        value.strip_prefix(quote)?.strip_suffix(quote)?
    } else {
        value
    };
    if value.is_empty()
        || value.chars().count() > 200
        || value.chars().any(|ch| ch.is_control() || matches!(ch, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
        || value.starts_with(['!', '*', '&', '>', '|', '[', '{'])
    {
        return None;
    }
    Some(value)
}

fn split(text: &str) -> Option<(&str, &str)> {
    if !text.starts_with("---") {
        return Some(("", text));
    }
    let (first, tail) = text.split_once('\n')?;
    if first.trim_end() != "---" {
        return None;
    }
    let mut offset = 0;
    let mut fields = 0;
    for row in tail.split_inclusive('\n') {
        if row.trim_end() == "---" {
            return if fields > 0 {
                Some((&tail[..offset], &tail[offset + row.len()..]))
            } else {
                Some(("", text))
            };
        }
        if !row.trim().is_empty() && !row.starts_with('#') && !row.starts_with(char::is_whitespace)
        {
            let key = row.split_once(':').map(|(key, _)| key);
            if !key.is_some_and(|key| {
                !key.is_empty()
                    && key
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            }) {
                // Horizontal rules in ordinary Markdown are content. Ambiguous
                // malformed metadata remains hidden once a field has begun.
                return (fields == 0).then_some(("", text));
            }
            fields += 1;
        }
        offset += row.len();
    }
    (fields == 0).then_some(("", text))
}

pub(super) fn project(scope: Scope, path: String, text: &str) -> Option<Document> {
    let (front, body) = split(text)?;
    if body.trim().is_empty() {
        return None;
    }
    let mut title = None;
    let mut name = None;
    let mut kind = None;
    let mut description = None;
    for row in front.lines() {
        if row.starts_with(char::is_whitespace) {
            continue;
        }
        let Some((field, value)) = row.split_once(':') else {
            continue;
        };
        match field {
            "title" => title = label(value),
            "name" => name = label(value),
            "description" => description = label(value),
            "type" => kind = label(value),
            _ => {}
        }
    }
    let filename = std::path::Path::new(&path);
    let fallback = if scope == Scope::Package {
        filename.parent()?.file_name()
    } else {
        filename.file_stem()
    };
    let title = title.or(name).or_else(|| fallback?.to_str())?.to_owned();
    let category = match (scope, kind) {
        (_, Some("knowledge_folder")) => return None,
        (Scope::Sites | Scope::Bucket(_), _)
        | (Scope::Skills | Scope::Package, Some("site_knowledge" | "domain_knowledge")) => "知识",
        (Scope::Skills | Scope::Package, Some("prompt_template")) | (Scope::Skills, None) => {
            "提示词"
        }
        (Scope::Skills | Scope::Package, _) => "技能",
        _ => return None,
    };
    let mut search = Zeroizing::new(body.to_lowercase());
    for value in [
        title.as_str(),
        name.unwrap_or_default(),
        description.unwrap_or_default(),
        &path,
    ] {
        search.push('\0');
        search.push_str(&value.to_lowercase());
    }
    Some(Document {
        title,
        body: Zeroizing::new(body.to_owned()),
        search,
        path,
        category,
    })
}
