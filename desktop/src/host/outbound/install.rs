//! The picker chooses one existing personal file. Preparing only inspects
//! it. A second explicit confirmation consumes the plan and the registration
//! generated for that same assistant. No third-party client is launched.
use super::{ClientKind, transport::valid_grant};
use crate::{Result, execution::patch::private_config::Snapshot};
use serde::de::{Deserializer, Error, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::{collections::BTreeMap, fmt, path::Path};
use zeroize::Zeroizing;

const TARGET: &str =
    "仅支持 Codex 的 ~/.codex/config.toml 和 Claude Code 的 ~/.claude.json。其他位置请手动配置。";
const INVALID: &str = "无法安全合并现有配置，请检查文件格式或手动添加。";
const EXISTS: &str = "已有 cmspark 配置，未覆盖。请先在助手中检查旧配置。";

pub(super) struct Plan {
    file: Snapshot,
    kind: ClientKind,
    at: usize,
    insert: Insert,
}

enum Insert {
    Toml,
    Json { servers: bool, comma: bool },
}

pub(super) fn prepare(path: &Path, kind: ClientKind) -> Result<Plan> {
    prepare_in(&std::env::home_dir().ok_or(TARGET)?, path, kind)
}

fn prepare_in(home: &Path, path: &Path, kind: ClientKind) -> Result<Plan> {
    let relative = match kind {
        ClientKind::Codex => ".codex/config.toml",
        ClientKind::Claude => ".claude.json",
        _ => return Err(TARGET.into()),
    };
    // Path equality alone normalizes dots and repeated separators.
    if path.as_os_str() != home.join(relative).as_os_str()
        || path
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
    {
        return Err(TARGET.into());
    }
    let file = Snapshot::open(home, path)?;
    let text = file.text();
    let (at, insert) = if kind == ClientKind::Codex {
        if has_server(text)? {
            return Err(EXISTS.into());
        }
        (text.len(), Insert::Toml)
    } else {
        let root = object(text)?;
        let (section, servers, comma) = if let Some(raw) = root.get("mcpServers") {
            let entries = object(raw.get())?;
            if entries
                .keys()
                .any(|name| name.eq_ignore_ascii_case("cmspark"))
            {
                return Err(EXISTS.into());
            }
            (raw.get(), true, !entries.is_empty())
        } else {
            (text.trim_start(), false, !root.is_empty())
        };
        // RawValue borrows a slice of this exact input. Insert after its
        // opening brace, never at a match in a string or project entry.
        let start = (section.as_ptr() as usize)
            .checked_sub(text.as_ptr() as usize)
            .ok_or(INVALID)?;
        if !text.get(start..).is_some_and(|s| s.starts_with('{')) {
            return Err(INVALID.into());
        }
        (start + 1, Insert::Json { servers, comma })
    };
    Ok(Plan {
        file,
        kind,
        at,
        insert,
    })
}

impl Plan {
    pub(super) fn path(&self) -> &Path {
        self.file.path()
    }

    pub(super) fn apply(self, config: &str) -> Result<()> {
        // Accept only the exact process and command emitted by Registry.
        // The fixed-size grant is the final variable in both templates.
        let start = config.rfind("cmg_").ok_or(INVALID)?;
        let secret = config
            .get(start..start + 68)
            .filter(|s| valid_grant(s))
            .ok_or(INVALID)?;
        let exe = std::env::current_exe().map_err(|_| INVALID)?;
        if self.kind.config(&exe, secret)?.as_str() != config {
            return Err(INVALID.into());
        }
        match self.insert {
            Insert::Toml => {
                let addition = Zeroizing::new(format!("\n{config}"));
                self.file.insert(self.at, &addition, |merged| {
                    if !has_server(merged)? {
                        return Err(INVALID.into());
                    }
                    Ok(())
                })
            }
            Insert::Json { servers, comma } => {
                let fragment = if servers {
                    object(config)?.get("mcpServers").ok_or(INVALID)?.get()
                } else {
                    config
                };
                let body = fragment
                    .strip_prefix('{')
                    .and_then(|s| s.strip_suffix('}'))
                    .ok_or(INVALID)?;
                let mut addition = Zeroizing::new(String::with_capacity(body.len() + 1));
                addition.push_str(body.trim_end());
                if comma {
                    addition.push(',');
                }
                self.file.insert(self.at, &addition, |merged| {
                    let section = object(merged)?.get("mcpServers").ok_or(INVALID)?.get();
                    if !object(section)?.contains_key("cmspark") {
                        return Err(INVALID.into());
                    }
                    Ok(())
                })
            }
        }
    }
}

fn has_server(text: &str) -> Result<bool> {
    let doc = toml_edit::ImDocument::parse(text).map_err(|_| INVALID)?;
    let Some(section) = doc.get("mcp_servers") else {
        return Ok(false);
    };
    let table = section.as_table().ok_or(INVALID)?;
    Ok(table
        .iter()
        .any(|(key, _)| key.eq_ignore_ascii_case("cmspark")))
}

// Borrow JSON values without round-tripping unrelated keys, number literals,
// escapes or whitespace. Refuse ambiguous duplicate keys at each merge level.
fn object(text: &str) -> Result<BTreeMap<String, &RawValue>> {
    struct Fields;
    impl<'de> Visitor<'de> for Fields {
        type Value = BTreeMap<String, &'de RawValue>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("object")
        }

        fn visit_map<M: MapAccess<'de>>(
            self,
            mut map: M,
        ) -> std::result::Result<Self::Value, M::Error> {
            let mut fields = BTreeMap::new();
            while let Some((key, value)) = map.next_entry()? {
                if fields.insert(key, value).is_some() {
                    return Err(M::Error::custom("duplicate key"));
                }
            }
            Ok(fields)
        }
    }
    let mut de = serde_json::Deserializer::from_str(text);
    let result = de.deserialize_map(Fields).map_err(|_| INVALID)?;
    de.end().map_err(|_| INVALID)?;
    Ok(result)
}

#[cfg(test)]
mod tests;
