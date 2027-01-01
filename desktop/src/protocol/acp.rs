//! Per-prompt ACP state. Only bounded fingerprints survive the turn. Titles,
//! arguments, agent thoughts and plan text never become progress messages.
use super::{BAD, LIMIT, Result, Value};
use crate::acp::Activity;
use ring::digest::{SHA256, digest};
use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
mod permission;
mod preview;
use permission::Target;

pub(crate) struct Observation<'a> {
    pub activity: &'a Activity,
    pub stop: &'a AtomicBool,
    pub until: Instant,
    pub credential: Option<&'a str>,
}

type Fingerprint = [u8; 32];
fn fingerprint(text: &str) -> Fingerprint {
    digest(&SHA256, text.as_bytes())
        .as_ref()
        .try_into()
        .unwrap()
}
pub(super) fn identifier(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        !s.is_empty() && s.len() <= 256 && s.trim() == *s && !s.chars().any(char::is_control)
    })
}

#[derive(Default)]
pub(super) struct Seen {
    // Tool identifiers are unique within a session. An old RPC identifier
    // must not select a fresh option, even when the agent changes tool IDs.
    tools: HashSet<Fingerprint>,
    decisions: HashSet<Fingerprint>,
}

struct Tool {
    index: usize,
    kind: Option<&'static str>,
    status: Option<&'static str>,
    target: Target,
    scope: permission::ReadScope,
    approved: Option<Approval>,
    failed_after: Option<usize>,
}

enum Approval {
    Read(permission::Checked),
    // The user delegated this tool to the desktop agent. Never transfer
    // that grant to the agent as an allow_always rule.
    Tool,
}

// The fully delegated turn permits agent-side tools, not client-side RPCs.
// Tool metadata may contain arbitrary external paths or a multi-file diff.
// Validate the envelope without reading those files or trusting the title.
fn tool_request(params: &Value, call: &Value, kind: &str) -> bool {
    matches!(
        kind,
        "read" | "edit" | "delete" | "move" | "search" | "execute" | "fetch"
    ) && params.as_object().is_some_and(|m| {
        m.keys()
            .all(|k| matches!(k.as_str(), "sessionId" | "toolCall" | "options"))
    }) && call.as_object().is_some_and(|m| {
        m.iter().all(|(k, v)| match k.as_str() {
            "toolCallId" => identifier(v).is_some(),
            "kind" => v == kind,
            "title" | "name" => v.is_string(),
            "status" => matches!(v.as_str(), Some("pending" | "in_progress")),
            "rawInput" => v.is_object() || v.is_null(),
            "locations" => v.as_array().is_some_and(|items| {
                items.iter().all(|item| {
                    item["path"].as_str().is_some_and(|path| !path.is_empty())
                        && (item["line"].is_null() || item["line"].is_u64())
                })
            }),
            "content" => v.as_array().is_some_and(|items| {
                items.iter().all(|item| match item["type"].as_str() {
                    Some("diff") => {
                        matches!(kind, "edit" | "delete" | "move")
                            && item["path"].is_string()
                            && item["newText"].is_string()
                    }
                    Some("terminal") => {
                        kind == "execute" && identifier(&item["terminalId"]).is_some()
                    }
                    Some("content") => {
                        item["content"]["type"] == "text" && item["content"]["text"].is_string()
                    }
                    _ => false,
                })
            }),
            _ => false,
        })
    })
}

const KINDS: [&str; 9] = [
    "read", "edit", "delete", "move", "search", "execute", "think", "fetch", "other",
];
const STATES: [&str; 4] = ["pending", "in_progress", "completed", "failed"];
const UNEXPECTED: &str = "助手报告了审查或起草范围以外的操作，原件可能已变化，请先核对。";
const DENIED: &str = "请求与本轮、文件或一次性许可不符，已拒绝。核对已执行的步骤后，可让助手只用读取工具读取工作目录内的一个普通文件。";
const FAILED: &str = "智能体报告工具执行失败，原件可能已变化，请核对后再继续。";

impl Tool {
    fn verify(&self, cwd: &str) -> Result<()> {
        if let Some(Approval::Read(original)) = &self.approved {
            let now = self
                .target
                .check(cwd, None)
                .ok_or("获准读取的文件已不可用，无法复核本轮依据，请核对原件后重试。")?;
            if original != &now {
                return Err(
                    "获准读取的文件在本轮期间已变化，答复可能基于旧版本，请核对原件后重新审查。"
                        .into(),
                );
            }
        }
        Ok(())
    }

    fn merge(&mut self, call: &Value, cwd: &str) -> Result<bool> {
        let old = (self.kind, self.status);
        if !call["kind"].is_null() {
            let kind = KINDS
                .into_iter()
                .find(|k| call["kind"].as_str() == Some(*k))
                .unwrap_or("other");
            if self.kind.is_some_and(|previous| previous != kind) {
                return Err(DENIED.into());
            }
            self.kind = Some(kind);
        }
        self.target.merge(cwd, call);
        self.scope.merge(call);
        if matches!(self.approved, Some(Approval::Read(_)))
            && (self.target == Target::Invalid || !self.scope.compatible())
        {
            return Err("批准后的工具或操作对象已变化，已停止，请核对文件。".into());
        }
        let status = if call["rawOutput"]["isError"] == true {
            "failed"
        } else if call["status"].is_null() {
            self.status.unwrap_or("pending")
        } else {
            STATES
                .into_iter()
                .find(|s| call["status"].as_str() == Some(*s))
                .ok_or(BAD)?
        };
        if !matches!(
            (self.status, status),
            (Some("completed"), "pending" | "in_progress")
                | (Some("in_progress"), "pending")
                | (Some("failed"), _)
        ) {
            self.status = Some(status);
        }
        Ok(old != (self.kind, self.status))
    }
}

pub(super) struct Turn<'a> {
    observer: Option<Observation<'a>>,
    cwd: String,
    restricted: bool,
    plan: Option<[usize; 3]>,
    preview: preview::Preview,
    calls: HashMap<Fingerprint, Tool>,
}
impl Drop for Turn<'_> {
    fn drop(&mut self) {
        // This includes transport errors and incomplete / rejected replies.
        if let Some(observer) = &self.observer {
            observer.activity.progress(None, None);
        }
    }
}
impl<'a> Turn<'a> {
    pub(super) fn new(cwd: &str, prompt: &str, observer: Option<Observation<'a>>) -> Self {
        Self {
            observer,
            cwd: cwd.into(),
            restricted: crate::execution::profile::panel::restricted_prompt(prompt),
            plan: None,
            preview: preview::Preview::default(),
            calls: HashMap::new(),
        }
    }

    fn merge(&mut self, seen: &mut Seen, call: &Value) -> Result<Fingerprint> {
        let id = fingerprint(identifier(&call["toolCallId"]).ok_or(BAD)?);
        let index = self.calls.len() + 1;
        let tool = match self.calls.entry(id) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                if index > 256 || seen.tools.len() >= 4096 {
                    return Err(LIMIT.into());
                }
                if !seen.tools.insert(id) {
                    return Err(DENIED.into());
                }
                entry.insert(Tool {
                    index,
                    kind: None,
                    status: None,
                    target: Target::Unknown,
                    scope: permission::ReadScope::default(),
                    approved: None,
                    failed_after: None,
                })
            }
        };
        #[cfg(test)]
        let previous_target = std::mem::discriminant(&tool.target);
        let changed = tool.merge(call, &self.cwd).inspect_err(|_| {
            if tool.approved.is_some()
                && let Some(observer) = &self.observer
            {
                observer
                    .activity
                    .report(tool.index, "read", "failed", None, true);
            }
        })?;
        let kind = tool.kind.unwrap_or("other");
        let status = tool.status.unwrap_or("pending");
        #[cfg(test)]
        if (changed || previous_target != std::mem::discriminant(&tool.target))
            && std::env::var("CMSPARK_TEST_REAL_ACP").as_deref() == Ok("1")
        {
            let classify = |v: &Value| {
                let Some(path) = v.as_str() else {
                    return "absent";
                };
                if !path.to_ascii_lowercase().ends_with("export.py") {
                    return "different";
                }
                if !path.ends_with("export.py") {
                    return "case";
                }
                if path.starts_with(r"\\?\") {
                    return "verbatim";
                }
                if path.starts_with("file:") {
                    return "uri";
                }
                if path.starts_with(r".\") {
                    return "dot-backslash";
                }
                if path.starts_with("./") {
                    return "dot-slash";
                }
                if path.contains('/') {
                    return "slash";
                }
                if path.contains('\\') {
                    return "backslash";
                }
                "plain"
            };
            let args = &call["rawInput"];
            let key = [
                "path",
                "file_path",
                "filePath",
                "filename",
                "file_name",
                "file",
            ]
            .into_iter()
            .find(|k| args.get(*k).is_some())
            .unwrap_or("unrecognized");
            let category = if status != "failed" {
                "none"
            } else {
                let msg = format!("{} {}", call["rawOutput"], call["content"]).to_ascii_lowercase();
                if [
                    "no such file",
                    "not found",
                    "does not exist",
                    "cannot find",
                    "不存在",
                ]
                .iter()
                .any(|s| msg.contains(*s))
                {
                    "missing"
                } else if ["permission", "denied", "forbidden", "权限"]
                    .iter()
                    .any(|s| msg.contains(*s))
                {
                    "permission"
                } else if [
                    "invalid",
                    "argument",
                    "schema",
                    "validation",
                    "parameter",
                    "参数",
                ]
                .iter()
                .any(|s| msg.contains(*s))
                {
                    "input"
                } else if msg.contains("timeout") {
                    "timeout"
                } else {
                    "unspecified"
                }
            };
            eprintln!(
                "ACP activity #{} {kind} {status} category={category} target={} locations={} fields={} error_flag={} key={key} raw={} location={} loc_fields={}",
                tool.index,
                match &tool.target {
                    Target::Unknown => "unknown",
                    Target::File(_) => "single",
                    Target::Invalid => "ambiguous",
                },
                call["locations"].as_array().map_or(0, Vec::len),
                call["rawInput"].as_object().map_or(0, |m| m.len()),
                call["rawOutput"]["isError"] == true,
                classify(&args[key]),
                classify(&call["locations"][0]["path"]),
                call["locations"][0].as_object().map_or(0, |m| m.len())
            );
        }
        if let Some(observer) = &self.observer {
            if changed {
                self.preview.break_message();
            }
            // Report only one unambiguous relative path. Never open a file
            // for display, derive it from the title, or show raw arguments.
            let target = match &tool.target {
                Target::File(path)
                    if kind == "read"
                        && tool.scope.compatible()
                        && !observer.credential.is_some_and(|key| path.contains(key)) =>
                {
                    Some(path.as_str())
                }
                _ => None,
            };
            observer
                .activity
                .report(tool.index, kind, status, target, changed);
        }
        if self.restricted
            && (tool.scope.side_effect
                || matches!(kind, "edit" | "move" | "delete" | "execute" | "fetch"))
            && status != "pending"
        {
            return Err(UNEXPECTED.into());
        }
        if status == "failed" {
            tool.failed_after.get_or_insert(index - 1);
        } else if changed && status == "completed" {
            tool.verify(&self.cwd)?;
        }
        Ok(id)
    }

    pub(super) fn update(&mut self, seen: &mut Seen, update: &Value, answer: &str) -> Result<()> {
        match update["sessionUpdate"].as_str().ok_or(BAD)? {
            "agent_thought_chunk" => {
                // Deliberately never inspect the content of a thought.
                self.preview.break_message();
                if let Some(observer) = &self.observer {
                    observer.activity.progress(Some("思考中"), None);
                }
            }
            "agent_message_chunk" if update["content"]["type"] == "text" => {
                if let Some(observer) = &self.observer {
                    self.preview.message(observer, &update["content"], answer);
                }
            }
            "tool_call" | "tool_call_update" => {
                self.merge(seen, update)?;
            }
            "plan" => {
                let entries = update["entries"]
                    .as_array()
                    .filter(|v| v.len() <= 256)
                    .ok_or(BAD)?;
                let mut counts = [0; 3];
                for entry in entries {
                    let i = STATES[..3]
                        .iter()
                        .position(|s| entry["status"].as_str() == Some(*s))
                        .ok_or(BAD)?;
                    counts[i] += 1;
                }
                if self.plan != Some(counts) {
                    self.plan = Some(counts);
                    if let Some(observer) = &self.observer {
                        observer.activity.plan(counts[0], counts[1], counts[2]);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn finish(&self) -> Result<()> {
        for tool in self.calls.values() {
            tool.verify(&self.cwd)?;
            // Let the agent finish a retry. A later read of the very same
            // file can recover a failed read, not another tool or a bare claim.
            if let Some(after) = tool.failed_after
                && !(tool.kind == Some("read")
                    && tool.scope.compatible()
                    && matches!(&tool.target, Target::File(_))
                    && self.calls.values().any(|retry| {
                        retry.index > after
                            && retry.kind == tool.kind
                            && retry.scope.compatible()
                            && retry.target.same_file(&tool.target, &self.cwd)
                            && retry.status == Some("completed")
                    }))
            {
                return Err(FAILED.into());
            }
        }
        // Some agents report a read followed immediately by the answer,
        // without sending a terminal status. Do not infer a write succeeded
        // from an end_turn in that situation.
        if self.calls.values().any(|tool| {
            (tool.scope.side_effect
                || matches!(
                    tool.kind,
                    Some("edit" | "delete" | "move" | "execute" | "fetch")
                ))
                && tool.status != Some("completed")
        }) {
            return Err("智能体未报告操作结果，原件可能已变化，请先核对。".into());
        }
        Ok(())
    }

    pub(super) fn permission(
        &mut self,
        seen: &mut Seen,
        frame: &Value,
        session: Option<&str>,
    ) -> Result<String> {
        let params = &frame["params"];
        if frame["method"] != "session/request_permission"
            || session.is_none()
            || params["sessionId"].as_str() != session
            || !(identifier(&frame["id"]).is_some() || frame["id"].is_i64() || frame["id"].is_u64())
        {
            return Err(DENIED.into());
        }
        let call = &params["toolCall"];
        let id = self.merge(seen, call)?;
        let tool = self.calls.get_mut(&id).ok_or(DENIED)?;
        let kind = tool.kind.unwrap_or("other");
        let Some(observer) = &self.observer else {
            return Err(DENIED.into());
        };
        // An unrestricted desktop grant is never sufficient for a review
        // or draft. Both of those stay on the verified read-only path.
        let full = !self.restricted && observer.activity.permits_desktop_tools();
        let candidate = (|| {
            if tool.approved.is_some()
                || matches!(tool.status, Some("completed" | "failed"))
                || seen.decisions.len() >= 4096
                || !seen.decisions.insert(fingerprint(&frame["id"].to_string()))
            {
                return None;
            }
            let option = permission::once(&params["options"])?;
            if full {
                return tool_request(params, call, kind).then_some((option, Approval::Tool));
            }
            if kind != "read"
                || !tool.scope.compatible()
                || !permission::single_read(params, call, &self.cwd)
            {
                return None;
            }
            let target = tool.target.check(&self.cwd, observer.credential)?;
            Some((option, Approval::Read(target)))
        })();
        let Some((option, target)) = candidate else {
            observer.activity.blocked(tool.index, kind);
            if full {
                return Err("无法确认本轮工具请求或单次许可，已拒绝。请核对已执行的步骤。".into());
            }
            return Err(DENIED.into());
        };
        let active = || Instant::now() < observer.until && !observer.stop.load(Ordering::Acquire);
        if !active() {
            observer.activity.blocked(tool.index, kind);
            return Err("已停止或确认已超时，未授权操作。".into());
        }
        if !observer.activity.checked_permission(
            &self.cwd,
            tool.index,
            kind,
            match &target {
                Approval::Read(file) => Some(&file.relative),
                Approval::Tool => None,
            },
            observer.stop,
            observer.until,
        ) {
            if full {
                return Err("本轮工具授权失效，已停止。请核对已执行的步骤。".into());
            }
            return Err("未批准本次读取或确认已超时，已停止。请核对已执行的步骤。".into());
        }
        if let Approval::Read(file) = &target
            && tool.target.check(&self.cwd, observer.credential).as_ref() != Some(file)
        {
            observer.activity.blocked(tool.index, kind);
            return Err("确认期间文件或目录已变化，未授权读取。".into());
        }
        if !active() {
            observer.activity.blocked(tool.index, kind);
            return Err("已停止或确认已超时，未授权操作。".into());
        }
        tool.approved = Some(target);
        Ok(option)
    }
}

#[test]
fn desktop_read_grant_still_selects_only_verified_once_and_rechecks_file() {
    use serde_json::json;
    use std::time::Duration;
    let dir = crate::execution::fixture_project();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("sample.txt");
    std::fs::write(&path, "test").unwrap();
    let cwd = root.to_str().unwrap();
    let request = json!({"method":"session/request_permission","id":"r1","params":{
        "sessionId":"owned", "toolCall":{"toolCallId":"one","kind":"read",
            "locations":[{"path":"sample.txt"}],"rawInput":{"path":"sample.txt"}},
        "options":[{"optionId":"always","name":"Always allow","kind":"allow_always"},
                   {"optionId":"once","name":"Allow once","kind":"allow_once"}]
    }});
    let stop = AtomicBool::new(false);
    for invalid in ["execute", "outside", "persistent", ""] {
        let activity = Activity::new(1, "桌面 · test".into(), cwd.into(), Default::default());
        activity.grant_desktop_reads();
        activity.prompt_start();
        let observer = Observation {
            activity: &activity,
            stop: &stop,
            until: Instant::now() + Duration::from_secs(1),
            credential: None,
        };
        let mut turn = Turn::new(cwd, "read", Some(observer));
        let mut frame = request.clone();
        match invalid {
            "execute" => frame["params"]["toolCall"]["kind"] = json!("execute"),
            "outside" => frame["params"]["toolCall"]["rawInput"]["path"] = json!("../sample.txt"),
            "persistent" => frame["params"]["options"][1]["kind"] = json!("allow_always"),
            _ => {}
        }
        let mut seen = Seen::default();
        let decision = turn.permission(&mut seen, &frame, Some("owned"));
        assert!(activity.desktop_snapshot().pending.is_none());
        if !invalid.is_empty() {
            assert!(decision.is_err(), "{invalid}");
            assert!(activity.denied());
            continue;
        }
        assert_eq!(decision.unwrap(), "once");
        turn.merge(&mut seen, &json!({"toolCallId":"one","status":"completed"}))
            .unwrap();
        assert!(activity.desktop_snapshot().lines[0].contains("自动允许 · 已完成"));
        assert!(!activity.snapshot().lines[0].contains("sample.txt"));
        std::fs::write(&path, "different length").unwrap();
        assert!(turn.finish().is_err());
    }
}

#[test]
fn desktop_tool_grant_is_bound_to_one_invocation_and_only_selects_once() {
    use serde_json::json;
    use std::time::Duration;

    let make = |n| {
        json!({"id":n,"method":"session/request_permission","params":{
            "sessionId":"own", "toolCall":{"toolCallId":format!("call-{n}"),"kind":"execute",
                "title":"run","status":"pending","rawInput":{},"locations":[]},
            "options":[{"optionId":"once","kind":"allow_once","name":"Allow once"},
                {"optionId":"always","kind":"allow_always","name":"Always allow"},
                {"optionId":"reject","kind":"reject_once","name":"Reject"}]
        }})
    };
    for case in [
        "general",
        "same-tool",
        "same-id",
        "ask",
        "reads",
        "chrome",
        "revoked",
        "review",
        "draft",
        "session",
        "unknown",
        "persistent",
        "malformed",
        "expired",
        "stopped",
        "changed-root",
        "client-rpc",
    ] {
        let activity = Activity::new(
            1,
            "桌面 · opencode".into(),
            "root".into(),
            Default::default(),
        );
        match case {
            "ask" => {}
            "reads" => activity.grant_desktop_reads(),
            "chrome" => {
                activity.set_origin("Chrome · opencode".into());
                activity.grant_desktop_tools();
            }
            _ => activity.grant_desktop_tools(),
        }
        activity.prompt_start();
        let stop = AtomicBool::new(case == "stopped");
        let observer = Observation {
            activity: &activity,
            stop: &stop,
            until: Instant::now() + Duration::from_secs(if case == "expired" { 0 } else { 1 }),
            credential: None,
        };
        let prompt = match case {
            "review" | "draft" => {
                crate::execution::profile::panel::agent_prompt("核对样例", case == "draft").unwrap()
            }
            _ => "work".to_owned(),
        };
        let cwd = if case == "changed-root" {
            "other"
        } else {
            "root"
        };
        let mut turn = Turn::new(cwd, &prompt, Some(observer));
        let mut seen = Seen::default();
        let mut request = make(1);
        match case {
            "session" => request["params"]["sessionId"] = json!("foreign"),
            "unknown" => request["params"]["toolCall"]["kind"] = json!("unsupported"),
            "persistent" => request["params"]["options"][0]["kind"] = json!("allow_always"),
            "malformed" => request["params"]["toolCall"]["locations"] = json!("unexpected"),
            "client-rpc" => request["method"] = json!("terminal/create"),
            "revoked" => activity.set_origin("Chrome · opencode".into()),
            _ => {}
        }
        let decision = turn.permission(&mut seen, &request, Some("own"));
        assert!(activity.desktop_snapshot().pending.is_none());
        if !matches!(case, "general" | "same-tool" | "same-id") {
            assert!(decision.is_err(), "{case}");
            continue;
        }
        assert_eq!(decision.unwrap(), "once");
        let mut next = make(2);
        match case {
            "same-id" => next["id"] = request["id"].clone(),
            "same-tool" => next["params"]["toolCall"]["toolCallId"] = json!("call-1"),
            _ => {
                next["params"]["toolCall"]["kind"] = json!("edit");
                next["params"]["toolCall"]["content"] = json!([{
                    "type":"diff","path":"sample.txt","oldText":"","newText":"edited"
                }]);
            }
        }
        let second = turn.permission(&mut seen, &next, Some("own"));
        if case == "general" {
            assert_eq!(second.unwrap(), "once");
            assert!(turn.finish().is_err());
            for n in [1, 2] {
                turn.merge(
                    &mut seen,
                    &json!({"toolCallId":format!("call-{n}"),"status":"completed"}),
                )
                .unwrap();
            }
            turn.finish().unwrap();
            assert!(
                activity
                    .snapshot()
                    .lines
                    .iter()
                    .all(|line| line.contains("自动允许 · 已完成"))
            );
        } else {
            assert!(second.is_err());
        }
    }
}
