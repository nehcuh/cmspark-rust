//! Plain text only. No renderer file IO, link execution, edits or confirmations.
use super::*;

pub struct Reader {
    pub title: String,
    pub text: String,
    pub status: String,
    kind: &'static str,
    target: String,
}

impl Companion {
    pub fn close_reader(&mut self) {
        self.reader = None;
        self.pending.remove(DOC_READ);
        self.pending.remove(FILE_READ);
    }

    /// Accept a UI row identity, never a path or a free-form resource identifier.
    pub fn read(&mut self, kind: &str, id: &str) -> Vec<Value> {
        if !self.online || id.is_empty() {
            return vec![];
        }
        let (kind, rows) = match kind {
            "skill" if !self.pending.contains_key(SKILLS) => ("skill", &self.skills),
            "knowledge" if !self.pending.contains_key(KNOWLEDGE) => ("knowledge", &self.knowledge),
            "file" => ("file", &self.files),
            _ => return vec![],
        };
        let Some(row) = rows.iter().find(|row| row.readable && row.id == id) else {
            return vec![];
        };
        let title = row.title.clone();
        let (request, target) = if kind == "file" {
            let (Some(thread), Some(revision), Some(path)) = (
                self.selected.clone(),
                self.workspace_revision.clone(),
                row.relative.clone(),
            ) else {
                return vec![];
            };
            let directory = row.directory;
            self.close_reader();
            if directory {
                self.directories.push((path, title));
                return self.list_directory();
            }
            let mut request = self.issue(FILE_READ, Some(&thread));
            request["revision"] = json!(revision);
            request["path"] = json!(path);
            (request, path)
        } else {
            self.close_reader();
            let mut request = self.issue(DOC_READ, None);
            request["kind"] = json!(kind);
            request["resource_id"] = json!(id);
            (request, id.to_owned())
        };
        self.reader = Some(Reader {
            title,
            kind,
            target,
            status: "正在读取正文…".into(),
            text: String::new(),
        });
        vec![request]
    }

    pub fn can_go_up(&self) -> bool {
        self.online && self.directories.len() > 1 && !self.pending.contains_key(FILES)
    }

    pub fn workspace_up(&mut self) -> Vec<Value> {
        if !self.can_go_up() {
            return vec![];
        }
        self.close_reader();
        self.directories.pop();
        self.list_directory()
    }

    pub(super) fn list_directory(&mut self) -> Vec<Value> {
        let (Some(target), Some(revision), Some((path, _))) = (
            self.selected.clone(),
            self.workspace_revision.clone(),
            self.directories.last().cloned(),
        ) else {
            return vec![];
        };
        self.files.clear();
        self.workspace_status = "正在读取工作目录…".into();
        let mut frame = self.issue(FILES, Some(&target));
        frame["revision"] = json!(revision);
        if path != "." {
            frame["path"] = json!(path);
        }
        vec![frame]
    }

    pub(super) fn read_failed(&mut self) {
        if let Some(reader) = &mut self.reader {
            reader.text.clear();
            reader.status = if reader.kind == "file" {
                "无法读取。请刷新目录，并选择不超过 512 KB 的 UTF-8 文本文件。"
            } else {
                "正文暂时不可用，请刷新列表后重试。"
            }
            .into();
        }
    }

    pub(super) fn finish_read(&mut self, method: &str, frame: &Value) {
        let Some(reader) = &mut self.reader else {
            return;
        };
        let Some((text, redacted, truncated)) =
            reader.decode(method, frame, self.workspace_revision.as_deref())
        else {
            self.read_failed();
            return;
        };
        reader.text = text.to_owned();
        reader.status = match (redacted, truncated) {
            (true, true) => "只读 · 已隐藏敏感内容，仅显示前 512 KB",
            (true, false) => "只读 · 已隐藏敏感内容",
            (false, true) => "只读 · 仅显示前 512 KB",
            (false, false) if text.is_empty() => "只读 · 暂无正文",
            (false, false) => "只读",
        }
        .into();
    }
}

impl Reader {
    fn decode<'a>(
        &self,
        method: &str,
        frame: &'a Value,
        revision: Option<&str>,
    ) -> Option<(&'a str, bool, bool)> {
        const LIMIT: usize = 512 * 1024;
        let (body, truncated) = match method {
            DOC_READ if self.kind != "file" => {
                let doc = &frame["doc"];
                if doc["resource_id"] != self.target || doc["kind"] != self.kind {
                    return None;
                }
                (doc, doc["truncated"].as_bool()?)
            }
            FILE_READ if self.kind == "file" => {
                let size = frame["size"].as_u64()?;
                if frame["path"] != self.target
                    || frame["revision"] != revision?
                    || size > LIMIT as u64
                    || (frame["redacted"] == false && frame["text"].as_str()?.len() as u64 != size)
                {
                    return None;
                }
                (frame, false)
            }
            _ => return None,
        };
        let redacted = body["redacted"].as_bool()?;
        let text = body["text"].as_str()?;
        // A truncated UTF-8 sequence may end in a replacement character.
        let max = if truncated { LIMIT + 2 } else { LIMIT };
        if body["complete"].as_bool()? == (redacted || truncated) || text.len() > max {
            return None;
        }
        Some((text, redacted, truncated))
    }
}
