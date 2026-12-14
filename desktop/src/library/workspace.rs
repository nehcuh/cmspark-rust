//! A single requested directory or file under a picker-bound workspace.
//! Never enumerate sibling contents or resolve a model-provided string as an OS path.
use super::{
    CHANGED, MAX_DEPTH, MAX_ENTRIES, MAX_FILE, Scope, check, directory, pinned_root, policy,
    read_document,
};
use serde_json::{Value, json};
use std::{fs::File, path::Path, sync::atomic::AtomicBool};

const UNAVAILABLE: &str = "无法预览，请核对相对路径、文件类型、大小和共享目录。";
const ENTRIES: usize = 64;
const PREVIEW: usize = 12 * 1024;

fn visible(text: &str) -> bool {
    !text.chars().any(|c| matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'))
}

fn component(name: &str) -> bool {
    #[cfg(windows)]
    if !directory::component(name) {
        return false;
    }
    name.len() <= 160 && policy::visible(name) && visible(name)
}

fn readable(name: &str) -> bool {
    policy::document(name)
        || name.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "rs" | "ts"
                    | "tsx"
                    | "js"
                    | "jsx"
                    | "py"
                    | "html"
                    | "css"
                    | "csv"
                    | "json"
                    | "toml"
            )
        })
}

pub(crate) struct Request {
    path: String,
    file: bool,
}

impl Request {
    pub(crate) fn parse(file: bool, args: &Value) -> crate::Result<Self> {
        let path = match args.get("path") {
            None if !file && args == &json!({}) => ".",
            Some(Value::String(v)) if args == &json!({"path": v}) => v,
            _ => return Err(UNAVAILABLE.into()),
        };
        if path.len() > 512
            || path.split('/').count() > MAX_DEPTH
            || !(path == "." && !file || path.split('/').all(component))
            || (file && !readable(path))
        {
            return Err(UNAVAILABLE.into());
        }
        Ok(Self {
            path: path.to_owned(),
            file,
        })
    }
    pub(crate) fn description(&self) -> String {
        let action = if self.file {
            "预览普通 UTF-8 文件（最大 512 KiB），仅展示前 12 KiB"
        } else {
            "列出本层可用子目录和文本文件，最多 64 项"
        };
        format!("{action}\n相对路径  {}", json!(self.path))
    }

    pub(crate) fn run(
        self,
        root: &Path,
        id: (u64, u64),
        stop: &AtomicBool,
    ) -> crate::Result<Value> {
        check(stop)?;
        policy::root(root).ok_or(UNAVAILABLE)?;
        let pinned = pinned_root(root, Some(id))?;
        let mut budget = MAX_ENTRIES;
        let parts: Vec<_> = if self.path == "." {
            vec![]
        } else {
            self.path.split('/').collect()
        };
        let data = self.visit(&pinned.directory, &parts, &mut budget, stop)?;
        if !pinned.unchanged(root) {
            return Err(CHANGED.into());
        }
        check(stop)?;
        Ok(data)
    }

    fn visit(
        &self,
        dir: &File,
        parts: &[&str],
        budget: &mut usize,
        stop: &AtomicBool,
    ) -> crate::Result<Value> {
        let mut entries = vec![];
        let mut listing = directory::Listing::new(dir).map_err(|_| UNAVAILABLE)?;
        let mut limited = false;
        while let Some(entry) = listing.next().map_err(|_| UNAVAILABLE)? {
            check(stop)?;
            if *budget == 0 || entries.len() == ENTRIES {
                limited = true;
                break;
            }
            *budget -= 1;
            let Ok(name) = entry.name.to_str() else {
                continue;
            };
            if !component(name) || parts.first().is_some_and(|expected| *expected != name) {
                continue;
            }
            let Some(child) = entry.inspect(dir) else {
                continue;
            };
            if parts.is_empty() {
                if child.is_directory() || (child.size() <= MAX_FILE && readable(name)) {
                    entries.push((name.to_owned(), child.is_directory()));
                }
                continue;
            }
            if !child.is_directory() {
                if parts.len() != 1 || !self.file || child.size() > MAX_FILE {
                    return Err(UNAVAILABLE.into());
                }
                let doc = read_document(dir, &child, self.path.clone(), Scope::Workspace)
                    .ok_or(UNAVAILABLE)?;
                if !visible(&doc.body) {
                    return Err(UNAVAILABLE.into());
                }
                let end = doc.body.floor_char_boundary(PREVIEW);
                return Ok(
                    json!({"path":self.path,"content":&doc.body[..end],"truncated":end < doc.body.len()}),
                );
            }
            if self.file && parts.len() == 1 {
                return Err(UNAVAILABLE.into());
            }
            let folder = child.open(dir).ok_or(UNAVAILABLE)?;
            let data = self.visit(&folder, &parts[1..], budget, stop)?;
            if !child.unchanged(dir, &folder) {
                return Err(CHANGED.into());
            }
            return Ok(data);
        }
        if !parts.is_empty() || self.file {
            return Err(UNAVAILABLE.into());
        }
        entries.sort_unstable();
        let entries: Vec<_> = entries
            .into_iter()
            .map(|(name, directory)| json!({"name":name, "directory":directory}))
            .collect();
        Ok(json!({"path":self.path,"entries":entries,"truncated":limited}))
    }
}
