//! The authenticated /desktop client. Only Companion owns history, tools, and files.
//! One instance per bridge. Request IDs stay unique across windows and reconnects.
//! The native transport handles authentication and never forwards another socket's events.

use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};

mod projection;
mod reader;
pub use reader::Reader;
#[cfg(test)]
mod tests;

const LIST: &str = "thread.list";
const SEARCH: &str = "thread.search";
const ARCHIVED: &str = "desktop.archive.list";
const PEEK: &str = "thread.peek";
const OPEN: &str = "desktop.thread.open";
const CREATE: &str = "desktop.thread.create";
const RENAME: &str = "desktop.thread.metadata.save";
const ARCHIVE_STATE: &str = "desktop.archive.state";
const ARCHIVE_SET: &str = "desktop.archive.set";
const SEND: &str = "desktop.chat.send";
const STOP: &str = "desktop.chat.stop";
const SKILLS: &str = "skill.list";
const KNOWLEDGE: &str = "knowledge.list";
const MCP: &str = "mcp.list";
const BROWSER: &str = "desktop.browser.status";
const TASKS: &str = "desktop.browser.tasks";
const WORKSPACE: &str = "desktop.workspace.state";
const FILES: &str = "desktop.workspace.list";
const FILE_READ: &str = "desktop.workspace.read";
const DOC_READ: &str = "desktop.resource.read";
static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Default)]
pub struct Row {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub updated_at: String,
    pub readable: bool,
    pub directory: bool,
    relative: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub role: String,
    pub content: String,
    pub live: bool,
    id: String,
}

struct Ticket {
    id: String,
    thread: Option<String>,
}

struct Run {
    id: String,
    thread: String,
    draft: Option<String>,
    subscribed: bool,
    accepted: bool,
    stopping: bool,
    outcome: RunOutcome,
}

// desktop/dialog.ts reports a reply in "done" and releases the run in
// "terminal". Neither proves the requested task or all its tools succeeded.
#[derive(Default)]
struct RunOutcome {
    saved_reply: bool,
    round_limit: bool,
    truncated: bool,
    confirmation_unavailable: bool,
    interrupted: bool,
}

impl RunOutcome {
    fn status(&self, terminal: &Value, stopping: bool) -> String {
        // The round cap intentionally has no final assistant message ID.
        let accounted_for = !self.interrupted
            && terminal["user_persisted"] == true
            && (self.saved_reply || self.round_limit);
        let mut text = match terminal["state"].as_str() {
            Some("stopped_or_failed") if stopping => "已停止。",
            Some("stopped_or_failed") => "生成已中止，请核对历史。",
            Some("done") if accounted_for => "",
            _ => "生成结果未确认，请核对历史。",
        }
        .to_owned();
        if self.round_limit {
            text.push_str("已达到本轮执行上限，任务未完成。");
        }
        if self.truncated {
            text.push_str("回复已被截断。");
        }
        if self.confirmation_unavailable {
            text.push_str("有操作因无法确认而未执行。");
        }
        text
    }
}

#[derive(Default)]
pub struct Companion {
    pub online: bool,
    pub threads: Vec<Row>,
    pub skills: Vec<Row>,
    pub knowledge: Vec<Row>,
    pub mcp: Vec<Row>,
    pub tabs: Vec<Row>,
    pub files: Vec<Row>,
    pub reader: Option<Reader>,
    pub selected: Option<String>,
    pub messages: Vec<Message>,
    pub preview: String,
    pub status: String,
    pub browser_status: String,
    pub workspace_status: String,
    pub showing_archive: bool,
    pub query: String,
    pub truncated: bool,
    pub conversation_font_size: String,

    // Each verb has at most one outstanding ticket. Superseding a read retires
    // its reply, including errors. Never replace live mutation tickets.
    pending: HashMap<&'static str, Ticket>,
    run: Option<Run>,
    verified: bool,
    follow_create: bool,
    first_message: Option<String>,
    persisted: Option<(String, String)>,
    archive_intent: Option<bool>,
    workspace_revision: Option<String>,
    // Only paths returned by the current directory listing and its ancestors.
    directories: Vec<(String, String)>,
}

fn valid_id(s: &str, max: usize) -> bool {
    (1..=max).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Companion {
    pub fn connected(&mut self) -> Vec<Value> {
        if self.online {
            return vec![];
        }
        self.online = true;
        self.status.clear();
        self.refresh()
    }

    pub fn disconnected(&mut self) -> Vec<Value> {
        *self = Self {
            status: "连接已断开，请重连后核对历史。".into(),
            ..Self::default()
        };
        vec![]
    }

    pub fn is_busy(&self) -> bool {
        self.run.is_some()
            || [CREATE, OPEN, ARCHIVE_STATE, ARCHIVE_SET]
                .iter()
                .any(|m| self.pending.contains_key(m))
    }

    pub fn is_sending(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|run| self.selected.as_ref() == Some(&run.thread))
    }

    pub fn can_send(&self) -> bool {
        self.online
            && self.verified
            && self.selected.is_some()
            && !self.showing_archive
            && !self.is_busy()
    }

    /// Only a persisted user event acknowledges a draft. The UI must compare
    /// both thread and original text before clearing a possibly newer draft.
    pub fn take_persisted(&mut self) -> Option<(String, String)> {
        self.persisted.take()
    }

    fn issue(&mut self, method: &'static str, target: Option<&str>) -> Value {
        let id = format!("gpui-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        let mut frame = json!({"type":method, "id":id});
        if let Some(thread) = target {
            frame["thread_id"] = json!(thread);
        }
        self.pending.insert(
            method,
            Ticket {
                id,
                thread: target.map(str::to_owned),
            },
        );
        frame
    }

    pub fn refresh(&mut self) -> Vec<Value> {
        if !self.online {
            return vec![];
        }
        self.close_reader();
        vec![
            self.list(),
            self.issue(SKILLS, None),
            self.issue(KNOWLEDGE, None),
            self.issue(MCP, None),
        ]
    }

    fn list(&mut self) -> Value {
        for key in [LIST, SEARCH, ARCHIVED] {
            self.pending.remove(key);
        }
        let method = if self.showing_archive {
            ARCHIVED
        } else if self.query.is_empty() {
            LIST
        } else {
            SEARCH
        };
        let mut request = self.issue(method, None);
        if !self.query.is_empty() {
            request["query"] = json!(self.query);
        }
        request
    }

    pub fn search(&mut self, query: &str) -> Vec<Value> {
        self.filter(query, false)
    }
    pub fn archived(&mut self, query: &str) -> Vec<Value> {
        self.filter(query, true)
    }

    fn filter(&mut self, query: &str, archived: bool) -> Vec<Value> {
        if !self.online {
            return vec![];
        }
        if query.encode_utf16().count() > 120 {
            self.status = "标题查询请控制在 120 个字符以内。".into();
            return vec![];
        }
        if archived != self.showing_archive {
            self.deselect();
            self.threads.clear();
            self.showing_archive = archived;
        }
        self.query = query.trim().to_owned();
        vec![self.list()]
    }

    pub fn peek(&mut self, target: &str) -> Vec<Value> {
        if !self.online || !valid_id(target, 64) {
            return vec![];
        }
        self.preview.clear();
        vec![self.issue(PEEK, Some(target))]
    }

    pub fn deselect(&mut self) {
        self.close_reader();
        for key in [OPEN, PEEK, ARCHIVE_STATE, BROWSER, TASKS, WORKSPACE, FILES] {
            self.pending.remove(key);
        }
        if !self.pending.contains_key(ARCHIVE_SET) {
            self.archive_intent = None;
        }
        if let Some(run) = &mut self.run {
            run.subscribed = false;
        }
        self.verified = false;
        self.selected = None;
        self.follow_create = false;
        self.first_message = None;
        self.workspace_revision = None;
        self.directories.clear();
        self.messages.clear();
        self.preview.clear();
        self.tabs.clear();
        self.files.clear();
        self.browser_status.clear();
        self.workspace_status.clear();
        self.status.clear();
    }

    pub fn open(&mut self, target: &str) -> Vec<Value> {
        if !self.online || !valid_id(target, 64) {
            return vec![];
        }
        self.deselect();
        self.selected = Some(target.to_owned());
        vec![self.issue(OPEN, Some(target))]
    }

    pub fn create(&mut self) -> Vec<Value> {
        if !self.online || self.is_busy() {
            return vec![];
        }
        self.follow_create = true;
        self.status = "正在新建对话…".into();
        vec![self.issue(CREATE, None)]
    }

    fn valid_message(&mut self, text: &str) -> bool {
        // Check before creating a conversation. Reserve room for the bridge's
        // 128-byte margin, the maximum thread and request IDs, and JSON keys.
        const MAX: usize = 10 * 1024 * 1024 - 320;
        if text.len() > MAX
            || (text.len() > MAX / 6
                && !serde_json::to_string(text).is_ok_and(|json| json.len() <= MAX))
        {
            self.status = "消息过长，请分段发送。".into();
            return false;
        }
        !text.trim().is_empty()
    }

    pub fn create_and_send(&mut self, text: &str) -> Vec<Value> {
        if !self.online || self.is_busy() || !self.valid_message(text) {
            return vec![];
        }
        let request = self.create();
        if !request.is_empty() {
            self.first_message = Some(text.to_owned());
        }
        request
    }

    pub fn rename(&mut self, name: &str) -> Vec<Value> {
        let Some(target) = self.selected.clone() else {
            return vec![];
        };
        if !self.online || !self.verified || self.pending.contains_key(RENAME) || self.is_busy() {
            return vec![];
        }
        let name = name.trim();
        if name.is_empty()
            || name.encode_utf16().count() > 200
            || name.chars().any(char::is_control)
        {
            self.status = "请输入 1–200 个字符的对话名称。".into();
            return vec![];
        }
        // The canonical metadata patch preserves all unspecified labels.
        let mut request = self.issue(RENAME, Some(&target));
        request["payload_json"] = Value::String(json!({"alias":name}).to_string());
        vec![request]
    }

    pub fn archive(&mut self) -> Vec<Value> {
        self.set_archived(true)
    }
    pub fn restore(&mut self) -> Vec<Value> {
        self.set_archived(false)
    }

    fn set_archived(&mut self, archived: bool) -> Vec<Value> {
        let Some(target) = self.selected.clone() else {
            return vec![];
        };
        if !self.online || !self.verified || self.is_busy() || archived == self.showing_archive {
            return vec![];
        }
        self.archive_intent = Some(archived);
        vec![self.issue(ARCHIVE_STATE, Some(&target))]
    }

    pub fn send(&mut self, text: &str) -> Vec<Value> {
        if !self.can_send() || !self.valid_message(text) {
            return vec![];
        }
        let thread = self.selected.clone().unwrap();
        let mut request = self.issue(SEND, Some(&thread));
        request["message"] = json!(text);
        self.run = Some(Run {
            id: self.pending[SEND].id.clone(),
            thread,
            draft: Some(text.to_owned()),
            subscribed: true,
            accepted: false,
            stopping: false,
            outcome: RunOutcome::default(),
        });
        self.status = "正在发送…".into();
        vec![request]
    }

    pub fn stop(&mut self) -> Vec<Value> {
        let Some(run) = &mut self.run else {
            return vec![];
        };
        if run.stopping || self.selected.as_ref() != Some(&run.thread) {
            return vec![];
        }
        run.stopping = true;
        let (thread, id) = (run.thread.clone(), run.id.clone());
        let mut request = self.issue(STOP, Some(&thread));
        request["run_id"] = json!(id);
        self.status = "正在停止…".into();
        vec![request]
    }

    pub fn browser(&mut self) -> Vec<Value> {
        if !self.online {
            return vec![];
        }
        self.pending.remove(TASKS);
        self.tabs.clear();
        self.browser_status = "正在连接扩展…".into();
        vec![self.issue(BROWSER, None)]
    }

    pub fn workspace(&mut self) -> Vec<Value> {
        if !self.online {
            return vec![];
        }
        self.close_reader();
        self.files.clear();
        self.workspace_revision = None;
        self.directories.clear();
        self.pending.remove(FILES);
        let Some(target) = self.selected.clone() else {
            self.workspace_status = "选择对话后查看工作目录。".into();
            return vec![];
        };
        self.workspace_status = "正在读取工作目录…".into();
        vec![self.issue(WORKSPACE, Some(&target))]
    }

    pub fn receive(&mut self, frame: Value) -> Vec<Value> {
        let Some(kind) = frame["type"].as_str() else {
            return vec![];
        };
        match kind {
            "desktop.ready" if !self.online && frame["protocol_version"] == 1 => {
                self.settings(&frame);
                return self.connected();
            }
            "desktop.close" | "desktop.offline" => return self.disconnected(),
            _ if !self.online => return vec![],
            "desktop.settings" => {
                self.settings(&frame);
                return vec![];
            }
            "desktop.chat.event" => return self.event(&frame),
            _ => {}
        }

        let Some(id) = frame["id"].as_str() else {
            return vec![];
        };
        let Some((&method, ticket)) = self.pending.iter().find(|(_, t)| t.id == id) else {
            return vec![];
        };
        let error = kind == "desktop.error";
        let matches = match method {
            LIST | SKILLS | KNOWLEDGE | MCP => method == kind,
            PEEK => kind == "thread.peek_result",
            SEARCH => kind == "thread.search_result",
            _ => kind.strip_suffix(".result") == Some(method),
        };
        if !matches && !error {
            return vec![];
        }
        if let Some(thread) = &ticket.thread
            && (!error || frame.get("thread_id").is_some())
            && frame["thread_id"].as_str() != Some(thread)
        {
            return vec![];
        }
        if matches!(method, SEND | STOP)
            && frame["ok"] == true
            && self.run.as_ref().map(|run| run.id.as_str()) != frame["run_id"].as_str()
        {
            return vec![];
        }

        let ticket = self.pending.remove(method).unwrap();
        let current = ticket.thread == self.selected;
        let ok = !error
            && (matches!(method, LIST | SEARCH | SKILLS | KNOWLEDGE | MCP) || frame["ok"] == true);
        if !ok {
            self.failed(method, current);
            return vec![];
        }
        match method {
            CREATE => {
                let Some(thread) = frame["thread_id"]
                    .as_str()
                    .filter(|s| valid_id(s, 64) && frame["created"] == true)
                else {
                    self.failed(CREATE, current);
                    return vec![];
                };
                if !self.follow_create {
                    return vec![self.list()];
                }
                let first = self.first_message.take();
                self.query.clear();
                self.showing_archive = false;
                let mut requests = self.open(thread);
                self.first_message = first;
                requests.push(self.list());
                return requests;
            }
            OPEN if current => {
                let thread = ticket.thread.unwrap();
                let Some(history) = projection::history(&frame["history"], &thread) else {
                    self.failed(OPEN, true);
                    return vec![];
                };
                self.messages = history;
                self.verified = true;
                if let Some(run) = &mut self.run {
                    run.subscribed = run.thread == thread && frame["owned_run_id"] == run.id;
                    if run.thread != thread {
                        self.status = "另一条对话仍在生成中。".into();
                    }
                }
                if let Some(first) = self.first_message.take() {
                    return self.send(&first);
                }
            }
            RENAME => {
                if frame["saved"] == true && frame["metadata"]["alias"].is_string() {
                    if current {
                        self.status = "对话已改名。".into();
                    }
                    return vec![self.list()];
                }
                self.failed(RENAME, current);
            }
            ARCHIVE_STATE if current => {
                let state = &frame["state"];
                let Some(archived) = self.archive_intent else {
                    return vec![];
                };
                if state["activity"] != "idle"
                    || state["archived"] != !archived
                    || !state["revision"].as_str().is_some_and(|s| hex(s, 64))
                {
                    self.failed(method, true);
                    return vec![];
                }
                let mut request = self.issue(ARCHIVE_SET, ticket.thread.as_deref());
                request["revision"] = state["revision"].clone();
                request["archived"] = json!(archived);
                return vec![request];
            }
            ARCHIVE_SET => {
                if self
                    .archive_intent
                    .take()
                    .is_some_and(|a| frame["archived"] == a && frame["saved"] == true)
                {
                    if current {
                        self.deselect();
                        self.status = if self.showing_archive {
                            "对话已恢复。"
                        } else {
                            "对话已归档。"
                        }
                        .into();
                    }
                    return vec![self.list()];
                }
                self.failed(method, current);
            }
            SEND => {
                if frame["accepted"] == true {
                    if let Some(run) = &mut self.run {
                        run.accepted = true;
                    }
                } else {
                    self.failed(method, current);
                }
            }
            STOP => {
                if frame["stopped"] != true {
                    self.failed(method, current);
                }
            }
            PEEK => {
                self.preview = frame["markdown"].as_str().unwrap_or_default().to_owned();
            }
            DOC_READ | FILE_READ => self.finish_read(method, &frame),
            BROWSER | TASKS | WORKSPACE | FILES => return self.panel(method, &frame),
            LIST | SEARCH | ARCHIVED | SKILLS | KNOWLEDGE | MCP => {
                let Some(rows) = projection::rows(method, &frame) else {
                    self.failed(method, current);
                    return vec![];
                };
                match method {
                    SKILLS => self.skills = rows,
                    KNOWLEDGE => self.knowledge = rows,
                    MCP => self.mcp = rows,
                    _ => {
                        self.threads = rows;
                        self.truncated = frame["truncated"] == true;
                    }
                }
            }
            _ => {}
        }
        vec![]
    }

    fn settings(&mut self, frame: &Value) {
        if let Some(size @ ("small" | "standard" | "large")) =
            frame["conversation_font_size"].as_str()
        {
            self.conversation_font_size = size.to_owned();
        }
    }

    fn failed(&mut self, method: &str, current: bool) {
        let message = match method {
            SEND => {
                self.run = None;
                self.pending.remove(STOP);
                "发送未确认，请核对历史后重试。"
            }
            STOP => {
                if let Some(run) = &mut self.run {
                    run.stopping = false;
                }
                "停止未确认，请核对运行状态。"
            }
            CREATE => {
                self.first_message = None;
                if !std::mem::take(&mut self.follow_create) {
                    return;
                }
                "新建未确认，请刷新对话列表。"
            }
            OPEN => {
                self.first_message = None;
                self.verified = false;
                "无法读取完整历史，请重新打开对话。"
            }
            RENAME => "改名未确认，请刷新列表核对。",
            ARCHIVE_STATE | ARCHIVE_SET => {
                self.archive_intent = None;
                "归档状态未改变或未确认，请刷新后核对。"
            }
            BROWSER | TASKS => {
                self.browser_status = "无法核对标签页，请检查 Chrome 扩展。".into();
                return;
            }
            WORKSPACE | FILES => {
                self.workspace_revision = None;
                self.directories.clear();
                self.files.clear();
                self.workspace_status = "无法读取工作目录，请刷新后核对。".into();
                return;
            }
            DOC_READ | FILE_READ => {
                self.read_failed();
                return;
            }
            LIST | ARCHIVED | SEARCH => "无法读取对话列表，请刷新后重试。",
            PEEK => {
                self.preview = "无法读取预览。".into();
                return;
            }
            SKILLS => {
                self.skills.clear();
                "无法读取技能列表。"
            }
            KNOWLEDGE => {
                self.knowledge.clear();
                "无法读取知识列表。"
            }
            MCP => "无法读取 MCP 列表。",
            _ => return,
        };
        if current
            || !matches!(
                method,
                OPEN | RENAME | ARCHIVE_STATE | ARCHIVE_SET | SEND | STOP
            )
        {
            self.status = message.to_owned();
        }
    }

    fn event(&mut self, frame: &Value) -> Vec<Value> {
        let Some(run) = self.run.as_mut() else {
            return vec![];
        };
        if !run.accepted
            || frame["id"] != run.id
            || frame["run_id"] != run.id
            || frame["thread_id"] != run.thread
        {
            return vec![];
        }
        let current = self.selected.as_ref() == Some(&run.thread);
        let kind = frame["kind"].as_str().unwrap_or_default();
        if kind == "terminal" {
            let run = self.run.take().unwrap();
            self.pending.remove(STOP);
            let mut requests = vec![];
            if current {
                self.verified = false;
                self.messages.retain(|m| !m.live);
                self.status = run.outcome.status(frame, run.stopping);
                requests.push(self.issue(OPEN, Some(&run.thread)));
            } else if self.status == "另一条对话仍在生成中。" {
                self.status.clear();
            }
            requests.push(self.list());
            return requests;
        }
        let persisted_id = frame["persisted"] == true
            && frame["message_id"]
                .as_str()
                .is_some_and(|id| valid_id(id, 128));
        // Evidence belongs to the accepted run even while viewing another
        // thread. Only the selected, subscribed thread can render live events.
        match kind {
            "done" => {
                run.outcome.saved_reply = persisted_id
                    && frame["truncated"].is_boolean()
                    && frame["round_limit"].is_boolean();
                run.outcome.round_limit |= frame["round_limit"] == true;
                run.outcome.truncated |= frame["truncated"] == true;
            }
            "confirmation_unavailable" => run.outcome.confirmation_unavailable = true,
            "aborted" | "error" => run.outcome.interrupted = true,
            _ => {}
        }
        let persisted = persisted_id && frame["content"].is_string();
        if kind == "user"
            && persisted
            && let Some(draft) = run.draft.take()
        {
            self.persisted = Some((run.thread.clone(), draft));
        }
        if !current || !run.subscribed {
            return vec![];
        }
        match kind {
            "user" | "assistant" if persisted => {
                let id = frame["message_id"].as_str().unwrap();
                if !self.messages.iter().any(|m| m.id == id) {
                    if kind == "assistant" && self.messages.last().is_some_and(|m| m.live) {
                        self.messages.pop();
                    }
                    self.messages.push(Message {
                        id: id.to_owned(),
                        role: kind.to_owned(),
                        content: frame["content"].as_str().unwrap().to_owned(),
                        live: false,
                    });
                }
                if kind == "user" && !run.stopping {
                    self.status = "正在生成…".into();
                }
            }
            "snapshot" if !run.stopping => {
                if let Some(content) = frame["content"].as_str() {
                    // chat.token is cumulative. Never append a snapshot as a delta.
                    if let Some(last) = self.messages.last_mut().filter(|m| m.live) {
                        last.content.clear();
                        last.content.push_str(content);
                    } else {
                        self.messages.push(Message {
                            id: String::new(),
                            role: "assistant".into(),
                            content: content.to_owned(),
                            live: true,
                        });
                    }
                }
            }
            "confirmation_unavailable" => self.status = "该操作需要原生确认，当前未执行。".into(),
            "aborted" | "error" => self.status = "生成中断，等待核对历史。".into(),
            _ => {}
        }
        vec![]
    }
}
