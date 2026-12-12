//! Decode only the native, redacted projections. Never render a raw response,
//! an internal error string, a filesystem path, or a browser capability token.
use super::*;
use std::collections::HashSet;

fn text<'a>(v: &'a Value, name: &str) -> &'a str {
    v[name].as_str().unwrap_or_default()
}

pub(super) fn history(v: &Value, thread: &str) -> Option<Vec<Message>> {
    if v["thread_id"] != thread {
        return None;
    }
    let messages = v["messages"].as_array()?;
    if messages.len() > 1000 {
        return None;
    }
    let mut seen = HashSet::new();
    messages
        .iter()
        .map(|row| {
            let id = row["id"].as_str()?;
            let role = row["role"].as_str()?;
            if !valid_id(id, 128) || !seen.insert(id) || !matches!(role, "user" | "assistant") {
                return None;
            }
            Some(Message {
                id: id.to_owned(),
                role: role.to_owned(),
                content: row["content"].as_str()?.to_owned(),
                live: false,
            })
        })
        .collect()
}

pub(super) fn rows(method: &str, frame: &Value) -> Option<Vec<Row>> {
    let collection = match method {
        LIST | SEARCH | ARCHIVED => "threads",
        MCP => "servers",
        SKILLS => "skills",
        KNOWLEDGE => "docs",
        _ => return None,
    };
    let items = frame[collection].as_array()?;
    if items.len() > 64 || !frame["truncated"].is_boolean() {
        return None;
    }
    items
        .iter()
        .map(|row| {
            let id = text(row, "id");
            let title = [text(row, "title"), text(row, "name"), id]
                .into_iter()
                .find(|t| !t.trim().is_empty())
                .unwrap_or("未命名");
            let detail = match method {
                MCP => text(row, "status").to_owned(),
                SKILLS | KNOWLEDGE => text(row, "description").to_owned(),
                _ => {
                    if !valid_id(id, 64) || (method == ARCHIVED && row["archived"] != true) {
                        return None;
                    }
                    let tags = row["user_tags"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .take(20)
                        .map(|tag| format!("#{tag}"));
                    row["topic_folder"]
                        .as_str()
                        .map(str::to_owned)
                        .into_iter()
                        .chain(tags)
                        .collect::<Vec<_>>()
                        .join(" · ")
                }
            };
            Some(Row {
                id: id.to_owned(),
                title: title.to_owned(),
                updated_at: text(row, "updated_at").to_owned(),
                detail,
                readable: matches!(method, SKILLS | KNOWLEDGE) && !id.is_empty(),
                ..Row::default()
            })
        })
        .collect()
}

fn tabs(frame: &Value) -> Option<Vec<Row>> {
    let choices = frame["choices"].as_array()?;
    if !hex(text(frame, "context_id"), 32)
        || !matches!(frame["remaining_ms"].as_u64(), Some(1..=15000))
        || !frame["truncated"].is_boolean()
        || choices.len() > 20
    {
        return None;
    }
    choices
        .iter()
        .enumerate()
        .map(|(index, choice)| {
            if !hex(text(choice, "selection_id"), 32) {
                return None;
            }
            let peer = choice["peer_label"].as_str()?;
            let hostname = choice["hostname"].as_str()?;
            let title = choice["title"].as_str()?;
            if [peer, hostname, title]
                .iter()
                .any(|s| s.encode_utf16().count() > 253)
            {
                return None;
            }
            let label = match text(choice, "association") {
                "task" => "任务中",
                "explicit_candidate" => "可选标签页",
                _ => return None,
            };
            Some(Row {
                id: index.to_string(),
                title: if title.is_empty() { hostname } else { title }.to_owned(),
                detail: format!("{hostname} · {peer} · {label}"),
                ..Row::default()
            })
        })
        .collect()
}

fn files(frame: &Value) -> Option<Vec<Row>> {
    let parent = frame["path"].as_str()?;
    let request = frame["id"].as_str()?;
    let entries = frame["entries"].as_array()?;
    if entries.len() > 500 || !frame["truncated"].is_boolean() {
        return None;
    }
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let detail = match (entry["readable"].as_bool()?, text(entry, "type")) {
                (false, "file" | "dir" | "other") => "不可读",
                (true, "file") => "文件",
                (true, "dir") => "文件夹",
                _ => return None,
            };
            let name = entry["name"].as_str()?;
            let readable = entry["readable"] == true;
            let relative = if readable {
                // Accept only the direct child returned by the controller. A
                // display name or a caller-supplied path is never a read grant.
                let path = entry["path"].as_str()?;
                let child = if parent == "." {
                    path
                } else {
                    path.strip_prefix(parent)?.strip_prefix(['/', '\\'])?
                };
                if child != name
                    || matches!(name, "" | "." | "..")
                    || name.contains(['/', '\\', '\0'])
                    || path.as_bytes().get(1) == Some(&b':')
                {
                    return None;
                }
                Some(path.to_owned())
            } else {
                None
            };
            Some(Row {
                id: format!("{request}-{index}"),
                title: name.to_owned(),
                detail: detail.into(),
                readable,
                directory: entry["type"] == "dir",
                relative,
                ..Row::default()
            })
        })
        .collect()
}

impl Companion {
    pub(super) fn panel(&mut self, method: &str, frame: &Value) -> Vec<Value> {
        match method {
            BROWSER => match text(frame, "availability") {
                "unavailable" => self.browser_status = "尚未连接 Chrome 扩展。".into(),
                "single_peer" | "multiple_peers" => {
                    if let Some(target) = self.selected.clone() {
                        self.browser_status = "正在读取标签页…".into();
                        return vec![self.issue(TASKS, Some(&target))];
                    }
                    self.browser_status = "扩展已连接，选择对话后查看标签页。".into();
                }
                _ => self.failed(method, true),
            },
            TASKS => {
                if let Some(rows) = tabs(frame) {
                    self.tabs = rows;
                    self.browser_status = if frame["truncated"] == true {
                        "仅显示部分标签页。"
                    } else if self.tabs.is_empty() {
                        "没有可显示的标签页。"
                    } else {
                        "已连接 · 只读快照"
                    }
                    .into();
                } else {
                    self.failed(method, true);
                }
            }
            WORKSPACE => {
                let state = &frame["state"];
                let revision = text(state, "revision");
                match text(state, "module") {
                    "disabled" => self.workspace_status = "工作目录模块未启用。".into(),
                    "enabled" if hex(revision, 64) => {
                        if state["bound"] == false {
                            self.workspace_status = "当前对话尚未绑定工作目录。".into();
                        } else if state["bound"] == true
                            && state["display_name"].is_string()
                            && self.selected.is_some()
                        {
                            self.workspace_revision = Some(revision.to_owned());
                            self.directories
                                .push((".".into(), text(state, "display_name").to_owned()));
                            return self.list_directory();
                        } else {
                            self.failed(method, true);
                        }
                    }
                    _ => self.failed(method, true),
                }
            }
            FILES => {
                if let Some(revision) = &self.workspace_revision
                    && frame["revision"].as_str() == Some(revision)
                    && self
                        .directories
                        .last()
                        .is_some_and(|(path, _)| frame["path"] == *path)
                    && let Some(rows) = files(frame)
                {
                    self.files = rows;
                    self.workspace_status = self
                        .directories
                        .iter()
                        .map(|(_, name)| name.as_str())
                        .collect::<Vec<_>>()
                        .join(" / ");
                    if frame["truncated"] == true {
                        self.workspace_status.push_str(" · 仅显示前 500 项");
                    }
                } else {
                    self.failed(method, true);
                }
            }
            _ => {}
        }
        vec![]
    }
}
