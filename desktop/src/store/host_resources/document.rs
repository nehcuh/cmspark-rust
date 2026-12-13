use super::{INVALID, Result, UNSUPPORTED, Value, json};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use uuid::Uuid;

#[cfg(target_os = "macos")]
use crate::library::policy;
#[cfg(not(target_os = "macos"))]
#[allow(dead_code)]
#[path = "../../library/policy.rs"]
mod policy;

const MAX: usize = 512 * 1024;
const SIZE: &str = "单份文档请使用不超过 512 KiB 的 UTF-8 纯文本。";
const PRIVATE: &str = "资料中可能包含凭证，请先移除敏感信息。";

pub(super) struct Document {
    pub meta: Value,
    pub body: String,
    pub front: String,
}

fn safe_text(s: &str) -> Result<()> {
    if s.len() > MAX
        || s.chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
    {
        return Err(SIZE.into());
    }
    if policy::sensitive(&s.to_lowercase()) {
        return Err(PRIVATE.into());
    }
    Ok(())
}

pub(super) fn label(value: &str, max: usize) -> Result<()> {
    if value.chars().count()>max || value.chars().any(|c|c.is_control() || matches!(c,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}')){
        return Err(INVALID.into());
    }
    safe_text(value)
}

fn payload(m: &Value, skill: bool) -> Result<(String, String)> {
    if ["url", "path", "dir_path", "zip_data"]
        .iter()
        .any(|k| m.get(k).is_some())
    {
        return Err(UNSUPPORTED.into());
    }
    if m["type"] == "skill.import-files" {
        let first = &m["files"][0];
        if m["files"].as_array().is_none_or(|v| v.len() != 1)
            || first["path"] != "SKILL.md"
            || m.get("content").is_some()
            || m.get("file").is_some()
        {
            return Err("只支持单独的 SKILL.md，不安装脚本或附件。".into());
        }
        return Ok((
            first["content"]
                .as_str()
                .filter(|s| s.len() <= MAX)
                .ok_or(INVALID)?
                .into(),
            String::new(),
        ));
    }
    if m.get("files").is_some() {
        return Err(INVALID.into());
    }
    if m.get("file").is_some() {
        if skill || m.get("content").is_some() {
            return Err(UNSUPPORTED.into());
        }
        let file = &m["file"];
        let name = file["name"].as_str().ok_or(INVALID)?;
        let (stem, ext) = name.rsplit_once('.').ok_or(UNSUPPORTED)?;
        if stem.trim().is_empty()
            || name.contains(['/', '\\', ':'])
            || name.starts_with('.')
            || !matches!(ext.to_lowercase().as_str(), "txt" | "md" | "markdown")
        {
            return Err(UNSUPPORTED.into());
        }
        label(stem, 200)?;
        let encoded = file["content"]
            .as_str()
            .filter(|s| s.len() <= MAX.div_ceil(3) * 4)
            .ok_or(SIZE)?;
        let bytes = STANDARD.decode(encoded).map_err(|_| SIZE)?;
        return Ok((String::from_utf8(bytes).map_err(|_| SIZE)?, stem.into()));
    }
    let raw = m["content"]
        .as_str()
        .filter(|s| s.len() <= MAX)
        .ok_or(SIZE)?;
    Ok((raw.into(), String::new()))
}

// Flat metadata only. Never expand aliases, YAML tags, commands or templates.
fn scalar(raw: &str) -> Result<String> {
    let s = raw.trim();
    if s.starts_with('"') {
        return serde_json::from_str(s).map_err(|_| INVALID.into());
    }
    if let Some(tail) = s.strip_prefix('\'') {
        return Ok(tail.strip_suffix('\'').ok_or(INVALID)?.replace("''", "'"));
    }
    if s.starts_with(['!', '*', '&', '>', '|', '[', '{']) {
        return Err(INVALID.into());
    }
    Ok(s.into())
}

fn front_fields(front: &str) -> Result<Value> {
    let mut out = json!({});
    let mut tags = false;
    for line in front.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if tags && let Some(item) = line.trim_start().strip_prefix("- ") {
            out["tags"]
                .as_array_mut()
                .ok_or(INVALID)?
                .push(json!(scalar(item)?));
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let (key, raw) = line.split_once(':').ok_or(INVALID)?;
        tags = key == "tags";
        if out.get(key).is_some() {
            return Err(INVALID.into());
        }
        if tags {
            let raw = raw.trim();
            if let Ok(values) = serde_json::from_str::<Vec<String>>(raw) {
                out["tags"] = json!(values);
                continue;
            }
            let items = raw
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(raw);
            let list = items
                .split(',')
                .filter(|s| !s.trim().is_empty())
                .map(scalar)
                .collect::<Result<Vec<_>>>()?;
            out["tags"] = json!(list);
        } else if matches!(key, "title" | "description" | "name" | "type" | "site") {
            out[key] = json!(scalar(raw)?);
        }
    }
    Ok(out)
}

impl Document {
    pub(super) fn id(&self) -> &str {
        self.meta["id"].as_str().unwrap_or_default()
    }

    pub(super) fn parse(m: &Value, skill: bool) -> Result<Self> {
        let (raw, fallback) = payload(m, skill)?;
        safe_text(&raw)?;
        let raw = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n");
        let (front, body) = crate::markdown::split(&raw).ok_or(INVALID)?;
        if front.len() > 32 * 1024 || body.trim().is_empty() {
            return Err(INVALID.into());
        }
        let fields = front_fields(front)?;
        let text = |key: &str| fields[key].as_str().filter(|s| !s.trim().is_empty());
        let id = if skill {
            let name = text("name").ok_or("技能需要包含 name 的 Markdown 文件头。")?;
            if name.starts_with('.')
                || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
                || name.trim() != name
                || matches!(name, "constructor" | "prototype" | "__proto__")
            {
                return Err(INVALID.into());
            }
            name.to_owned()
        } else {
            Uuid::new_v4().to_string()
        };
        let site = text("site");
        let kind = if skill {
            let code = text("type").unwrap_or("prompt_template");
            if !matches!(code, "prompt_template" | "tool_chain" | "sub_agent") {
                return Err("请将知识文档导入知识库。".into());
            }
            code
        } else if site.is_some() || fields["type"] == "site_knowledge" {
            "site_knowledge"
        } else {
            "domain_knowledge"
        };
        let first = body
            .trim_start()
            .lines()
            .next()
            .unwrap_or("")
            .trim_start_matches('#')
            .trim();
        let heading = first.chars().take(80).collect::<String>();
        let title = text("title")
            .or_else(|| text("name"))
            .unwrap_or(if fallback.is_empty() {
                &heading
            } else {
                &fallback
            });
        let mut meta = json!({
            "name":id,"id":id,"title":title,"description":text("description").unwrap_or(""),
            "type":kind,"builtin":false,"folder":"","tags":fields.get("tags").cloned().unwrap_or(json!([]))
        });
        if let Some(site) = site {
            meta["site"] = json!(site);
        }
        let mut result = Self {
            meta,
            body: body.into(),
            front: if skill { front.into() } else { String::new() },
        };
        if !skill && m["type"] == "knowledge.import" {
            result.patch_meta(m);
        }
        result.validate()?;
        Ok(result)
    }

    fn patch_meta(&mut self, m: &Value) {
        for key in ["title", "description", "tags"] {
            if let Some(value) = m.get(key) {
                self.meta[key] = value.clone();
            }
        }
    }

    pub(super) fn update(&mut self, m: &Value) -> Result<()> {
        if !["title", "description", "tags", "body"]
            .iter()
            .any(|key| m.get(key).is_some())
        {
            return Err(INVALID.into());
        }
        self.patch_meta(m);
        if let Some(value) = m.get("body") {
            self.body = value.as_str().ok_or(INVALID)?.into();
        }
        self.validate()
    }

    pub(super) fn validate(&self) -> Result<()> {
        if self.id().is_empty()
            || self.id().len() > 256
            || self.body.trim().is_empty()
            || self.body.len() + self.front.len() > MAX
        {
            return Err(INVALID.into());
        }
        safe_text(&self.body)?;
        safe_text(&self.front)?;
        for (k, max) in [
            ("name", 200),
            ("title", 200),
            ("description", 500),
            ("site", 256),
        ] {
            let value = self.meta[k].as_str().unwrap_or_default();
            if k != "site" && !self.meta[k].is_string() || k == "title" && value.trim().is_empty() {
                return Err(INVALID.into());
            }
            label(value, max)?;
        }
        let tags = self.meta["tags"]
            .as_array()
            .filter(|t| t.len() <= 32)
            .ok_or(INVALID)?;
        for v in tags {
            label(
                v.as_str().filter(|t| !t.trim().is_empty()).ok_or(INVALID)?,
                64,
            )?;
        }
        Ok(())
    }

    pub(super) fn markdown(&self, skill: bool) -> Result<String> {
        let front = if skill {
            self.front.clone()
        } else {
            let mut head = String::new();
            for field in ["name", "title", "description", "tags", "type", "site"] {
                if let Some(value) = self.meta.get(field) {
                    head.push_str(&format!("{field}: {value}\n"));
                }
            }
            head
        };
        let full = format!("---\n{front}---\n{}", self.body);
        safe_text(&full)?;
        Ok(full)
    }
}
