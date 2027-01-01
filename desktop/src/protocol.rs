//! Each request is a separate user approval, even on a retained stdio link.
//! Never advertise filesystem, sampler, or terminal access.
//! A server cannot turn its response into permission to start another action.
use crate::Result;
use serde_json::{Value, json};
mod acp;
pub(crate) use acp::Observation;
pub mod http;
mod mcp;
pub(crate) mod options;
pub(crate) use mcp::{accepts, prompt_args, public_item};
#[cfg(test)]
mod tests;

pub trait Transport {
    fn acp_setting_start(&mut self, _model: bool) {}
    fn negotiated(&mut self, _version: &str) -> Result<()> {
        Ok(())
    }
    // A failed write can already have reached the agent. From here on
    // disconnects must be treated as an unknown outcome, not a safe retry.
    fn acp_prompt_start(&mut self) {}
    fn send(&mut self, frame: &Value) -> Result<()>;
    fn receive(&mut self) -> Result<Value>;
}
pub enum Operation {
    McpList,
    McpReviewed { entry: Value, op: Box<Operation> },
    McpCall { name: String, arguments: Value },
    McpRead { uri: String },
    McpPrompt { name: String, arguments: Value },
    AcpPrompt { cwd: String, prompt: String },
}
pub(crate) const BAD: &str = "服务协议或响应不符合预期，操作可能已生效，请核对。";
pub(crate) const ACP_VERSION: &str = "智能体未协商 ACP v1";
pub(crate) const ACP_AUTH: &str = "服务拒绝了请求或报告错误。助手要求身份验证。";
pub(crate) const ACP_METHOD: &str = "服务拒绝了请求或报告错误。程序不支持所需的 ACP 方法。";
pub(crate) const ACP_RESUME: &str = "无法接续原会话，本次问题未发送。";
pub(crate) const ACP_CONFIG: &str = "助手未确认所选模型或模式，本次问题未发送。";
const RPC_ERROR: &str = "服务拒绝了请求或报告错误。";
const LIMIT: &str = "服务响应超出限制";
// Count all incoming frames, including handshake and control messages.
// ACP providers can stream several updates per token over a 180 s turn.
const ACP_FRAMES: usize = 65_536;
// Keep credentials printable and unambiguous when detecting raw or JSON
// reflected tokens. Never allow whitespace or header delimiters CR/LF.
pub(crate) fn valid_credential(token: &str) -> bool {
    (1..=4096).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
}
struct Client<'a, T> {
    link: &'a mut T,
    context: &'a mut Context,
    remaining: usize,
    text: String,
    turn: Option<acp::Turn<'a>>,
}
// Only bounded selectors and usage can cross this boundary with a live
// session. Do not retain answer text, instructions or tool declarations.
#[derive(Default)]
pub(crate) struct Context {
    pub(crate) options: options::Options,
    pub(crate) review: Option<options::Review>,
    // A desktop decision for this turn only. Never derive it from agent metadata.
    pub(crate) desktop_permission: Option<&'static str>,
    pub(crate) settings_changed: bool,
    reported_kimi: Option<bool>,
    native_permission_set: bool,
    serial: u64,
    established: Option<Established>,
    idle_usage_left: u8,
    // Keep only bounded identifier fingerprints to disallow stale approvals.
    seen: acp::Seen,
}
enum Established {
    Mcp([bool; 3]),
    Acp {
        cwd: String,
        id: String,
        resumable: bool,
    },
    Resume {
        cwd: String,
        id: String,
    },
    // A failed resume or an incomplete turn must never implicitly fall
    // through to session/new or expose an earlier successful offer.
    AcpPending,
}
pub(crate) fn control_reply(op: &str, token: &Value) -> Result<Value> {
    if !token.is_string() && !token.is_number() {
        return Err(BAD.into());
    }
    let deny = match op {
        "session/request_permission" | "request_permission" => {
            json!({"result":{"outcome":{"outcome":"cancelled"}}})
        }
        "ping" => json!({"result":{}}),
        _ => json!({"error":{"code":-32601,"message":"Unsupported request"}}),
    };
    let mut response = deny;
    response["id"] = token.clone();
    response["jsonrpc"] = json!("2.0");
    Ok(response)
}
impl<T: Transport> Client<'_, T> {
    fn request(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<Value> {
        let configuring = matches!(
            method,
            "session/set_config_option" | "session/set_mode" | "session/set_model"
        );
        let restoring = method == "session/resume"
            || (method == "initialize"
                && matches!(self.context.established, Some(Established::AcpPending)));
        self.context.serial += 1;
        let id = self.context.serial;
        self.link
            .send(&json!({"jsonrpc":"2.0","method":method,"id":id,"params":params}))?;
        while self.remaining > 0 {
            self.remaining -= 1;
            let frame = self.link.receive()?;
            if frame["jsonrpc"] != "2.0" {
                return Err(BAD.into());
            }
            if let Some(op) = frame.get("method") {
                let op = op.as_str().ok_or(BAD)?;
                if frame.get("result").is_some() || frame.get("error").is_some() {
                    return Err(BAD.into());
                }
                // session/resume has no history stream. No content, tool,
                // or permission belongs to the new question yet.
                if restoring && op != "ping" {
                    if let Some(token) = frame.get("id") {
                        self.link.send(&control_reply(op, token)?)?;
                    }
                    return Err(ACP_RESUME.into());
                }
                // A configuration RPC cannot execute a user's turn, contribute
                // to its text or obtain a tool grant. Some peers notify before
                // acknowledging the change (including a partial config list).
                if configuring && op != "ping" {
                    if let Some(token) = frame.get("id") {
                        self.link.send(&control_reply(op, token)?)?;
                        return Err(ACP_CONFIG.into());
                    }
                    if op != "session/update"
                        || frame["params"]["sessionId"].as_str() != session
                        || !matches!(
                            frame["params"]["update"]["sessionUpdate"].as_str(),
                            Some(
                                "usage_update"
                                    | "current_mode_update"
                                    | "config_option_update"
                                    | "available_commands_update"
                            )
                        )
                    {
                        return Err(ACP_CONFIG.into());
                    }
                    let u = &frame["params"]["update"];
                    if u["sessionUpdate"] == "current_mode_update"
                        && u["currentModeId"] != params["value"]
                        && u["currentModeId"] != params["modeId"]
                    {
                        return Err(ACP_CONFIG.into());
                    }
                    if u["sessionUpdate"] == "config_option_update"
                        && let Some(config) = params["configId"].as_str()
                        && u["configOptions"].as_array().is_some_and(|rows| {
                            rows.iter()
                                .any(|r| r["id"] == config && r["currentValue"] != params["value"])
                        })
                    {
                        return Err(ACP_CONFIG.into());
                    }
                    continue;
                }
                if let Some(token) = frame.get("id") {
                    let mut response = control_reply(op, token)?;
                    if let Some(turn) = &mut self.turn
                        && matches!(op, "session/request_permission" | "request_permission")
                    {
                        let option = turn.permission(&mut self.context.seen, &frame, session);
                        if let Ok(option) = &option {
                            response["result"]["outcome"] =
                                json!({"outcome":"selected","optionId":option});
                        }
                        // An explicit denial must not become a successful
                        // answer just because the agent later says end_turn.
                        self.link.send(&response)?;
                        option?;
                    } else {
                        self.link.send(&response)?;
                        if self.turn.is_some()
                            && (op.starts_with("fs/") || op.starts_with("terminal/"))
                        {
                            return Err(
                                "未向助手授予本机文件系统或终端访问能力，本轮已停止。".into()
                            );
                        }
                    }
                } else if matches!(op, "session/update" | "session/update_session") {
                    let packet = &frame["params"];
                    if session.is_none() || packet["sessionId"].as_str() != session {
                        return Err(BAD.into());
                    }
                    let update = &packet["update"];
                    if self.context.options.update(update) {
                        continue;
                    }
                    if update["sessionUpdate"] == "agent_message_chunk"
                        && update["content"]["type"] == "text"
                    {
                        let chunk = update["content"]["text"].as_str().ok_or(BAD)?;
                        if self.text.len() + chunk.len() > 1024 * 1024 {
                            return Err("ACP 回答正文超过 1 MiB，已停止。".into());
                        }
                        self.text.push_str(chunk);
                    }
                    if let Some(turn) = &mut self.turn {
                        // Only project text already validated for this session
                        // and accepted within the final answer's size limit.
                        turn.update(&mut self.context.seen, update, &self.text)?;
                    }
                } else if self.turn.is_some()
                    && matches!(op, "session/request_permission" | "request_permission")
                {
                    return Err(BAD.into());
                }
                continue;
            }
            if frame["id"].as_u64() != Some(id) {
                return Err(BAD.into());
            }
            if let Some(error) = frame.get("error") {
                // Only trust a structured code for the outstanding RPC.
                // Neither an agent's message nor its data is safe to show.
                if self.turn.is_some()
                    && frame.get("result").is_none()
                    && error["message"].is_string()
                {
                    match (method, error["code"].as_i64()) {
                        ("session/new" | "session/resume" | "session/prompt", Some(-32000)) => {
                            return Err(ACP_AUTH.into());
                        }
                        ("initialize" | "session/new" | "session/prompt", Some(-32601)) => {
                            return Err(ACP_METHOD.into());
                        }
                        _ => {}
                    }
                }
                return Err(RPC_ERROR.into());
            }
            if !frame["result"].is_object() {
                return Err(BAD.into());
            }
            return Ok(frame["result"].clone());
        }
        if self.turn.is_some() {
            return Err(format!("ACP 本轮协议消息超过 {ACP_FRAMES} 条，已停止。"));
        }
        Err(LIMIT.into())
    }
    fn initialize_agent(&mut self) -> Result<bool> {
        let info = self.request(
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{},"clientInfo":{"name":"CMspark","version":version()}}),
            None,
        )?;
        if info["protocolVersion"] != 1 {
            return Err(ACP_VERSION.into());
        }
        self.context.reported_kimi = info["agentInfo"]["name"]
            .as_str()
            .map(|name| name == "Kimi Code CLI");
        Ok(info["agentCapabilities"]["sessionCapabilities"]["resume"].is_object())
    }

    fn resume_agent(&mut self, cwd: &str, id: &str) -> Result<()> {
        if !self.initialize_agent()? {
            return Err(ACP_RESUME.into());
        }
        let result = self
            .request(
                "session/resume",
                json!({"cwd": cwd, "sessionId": id, "mcpServers":[]}),
                None,
            )
            .map_err(|error| {
                if error == ACP_AUTH {
                    error
                } else {
                    ACP_RESUME.to_string()
                }
            })?;
        // The v1 response is normally just modes/configOptions. A provider
        // echoing the destination must not substitute another session.
        if !result.as_object().is_some_and(|fields| {
            fields.iter().all(|(key, value)| match key.as_str() {
                "sessionId" => value.as_str() == Some(id),
                "cwd" => value.as_str() == Some(cwd),
                "models" | "modes" | "_meta" => value.is_object() || value.is_null(),
                "configOptions" => value.is_array() || value.is_null(),
                _ => false,
            })
        }) {
            return Err(ACP_RESUME.into());
        }
        self.context.options = options::Options::from_session(&result);
        Ok(())
    }

    fn configure(&mut self, id: &str, review: options::Review) -> Result<()> {
        let mut expected = review.original;
        if !expected.same_settings(&self.context.options) {
            return Err(ACP_CONFIG.into());
        }
        for change in review.changes {
            let (method, params) = self.context.options.request(id, &change)?;
            self.link
                .acp_setting_start(change.kind == options::Kind::Model);
            let answer = self.request(method, params, Some(id))?;
            self.context.options.confirm(&change, &answer)?;
            expected.select(&change)?;
            // One setter may also change another category. Never silently
            // send under a different destination or mode.
            if !expected.same_settings(&self.context.options) {
                return Err(ACP_CONFIG.into());
            }
        }
        Ok(())
    }

    fn configure_turn(&mut self, id: &str, permission: Option<&'static str>) -> Result<()> {
        let review = self.context.review.take();
        let mode = self.context.options.mode.as_ref();
        // OpenCode's build/plan and other agents' mode IDs have different
        // semantics. On an unnamed peer require the complete Kimi family.
        let kimi = self.context.reported_kimi.unwrap_or_else(|| {
            mode.is_some_and(|m| {
                ["default", "plan", "yolo", "auto"]
                    .iter()
                    .all(|id| m.choices.iter().any(|choice| choice.id == *id))
            })
        });
        let native = permission.filter(|_| kimi);
        if let Some(target) = native {
            if !matches!(target, "auto" | "yolo")
                || !mode.is_some_and(|m| m.choices.iter().any(|c| c.id == target))
                || review.as_ref().is_some_and(|r| {
                    r.changes
                        .iter()
                        .any(|change| change.kind == options::Kind::Mode && change.id != target)
                })
            {
                return Err(ACP_CONFIG.into());
            }
        } else if self.context.native_permission_set {
            // The agent retains its mode even if a new desktop turn lacks
            // approval. Do not send that turn on the elevated process.
            return Err(ACP_CONFIG.into());
        }
        if let Some(review) = review {
            self.configure(id, review)?;
        }
        if let Some(target) = native
            && self
                .context
                .options
                .mode
                .as_ref()
                .is_none_or(|m| m.current != target)
        {
            self.configure(
                id,
                options::Review {
                    original: self.context.options.clone(),
                    changes: vec![options::Selection {
                        kind: options::Kind::Mode,
                        id: target.into(),
                    }],
                },
            )?;
        }
        self.context.native_permission_set = native.is_some();
        Ok(())
    }

    fn acp(&mut self, cwd: String, prompt: String) -> Result<String> {
        let permission = self.context.desktop_permission.take();
        let (id, resumable) = match &self.context.established {
            Some(Established::Acp {
                cwd: path,
                id,
                resumable,
            }) if &cwd == path => (id.clone(), *resumable),
            Some(Established::Resume { cwd: path, id }) => {
                if &cwd != path || !valid_session_id(id) {
                    return Err(ACP_RESUME.into());
                }
                let id = id.clone();
                self.context.established = Some(Established::AcpPending);
                self.resume_agent(&cwd, &id)?;
                (id, true)
            }
            Some(_) => return Err(BAD.into()),
            None => {
                let resumable = self.initialize_agent()?;
                let created =
                    self.request("session/new", json!({"cwd":cwd,"mcpServers":[]}), None)?;
                let id = created["sessionId"]
                    .as_str()
                    .filter(|v| valid_session_id(v))
                    .ok_or(BAD)?
                    .to_owned();
                self.context.options = options::Options::from_session(&created);
                (id, resumable)
            }
        };
        self.context.established = Some(Established::AcpPending);
        self.configure_turn(&id, permission)
            .map_err(|_| ACP_CONFIG)?;
        // Never show an earlier measurement as this turn's usage.
        self.context.options.usage = None;
        let started = self.context.options.clone();
        self.link.acp_prompt_start();
        let result = self.request(
            "session/prompt",
            json!({"sessionId":id,"prompt":[{"type":"text","text":prompt}]}),
            Some(&id),
        )?;
        if result["stopReason"] == "cancelled" {
            return Err("智能体已取消本轮操作，请核对已执行的步骤。".into());
        }
        if result["stopReason"] != "end_turn" || self.text.trim().is_empty() {
            return Err("智能体未正常返回完整的文本答复。".into());
        }
        if let Some(turn) = &self.turn {
            turn.finish()?;
        }
        self.context.established = Some(Established::Acp { cwd, id, resumable });
        self.context.settings_changed = !started.same_settings(&self.context.options);
        self.context.idle_usage_left = IDLE_USAGE_LIMIT;
        Ok(std::mem::take(&mut self.text))
    }
}
fn valid_session_id(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 1024 && !value.chars().any(char::is_control)
}
fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
pub fn run(op: Operation, link: &mut impl Transport) -> Result<String> {
    Context::default().run(op, link)
}
// Bound post-turn metadata across all idle polls. This never extends the
// process lifetime, grants a capability or preserves data for the next prompt.
const IDLE_USAGE_LIMIT: u8 = 64;
impl Context {
    pub(crate) fn resume_offer(&self) -> Option<(String, String)> {
        match &self.established {
            Some(Established::Acp {
                cwd,
                id,
                resumable: true,
            }) => Some((cwd.clone(), id.clone())),
            _ => None,
        }
    }

    pub(crate) fn for_resume(cwd: String, id: String) -> Self {
        Self {
            established: Some(Established::Resume { cwd, id }),
            ..Self::default()
        }
    }

    // Kimi Code reports context usage after the final session/prompt response.
    // Accept only a notification for this exact live ACP conversation. The
    // ordinary per-drain frame and byte limits still apply before this point.
    pub(crate) fn discard_idle_usage(&mut self, frame: &Value) -> bool {
        let Some(Established::Acp { id, .. }) = &self.established else {
            return false;
        };
        let params = &frame["params"];
        let update = &params["update"];
        if self.idle_usage_left == 0
            || frame["jsonrpc"] != "2.0"
            || frame["method"] != "session/update"
            || frame.get("id").is_some()
            || frame.get("result").is_some()
            || frame.get("error").is_some()
            || params["sessionId"].as_str() != Some(id.as_str())
            || update["sessionUpdate"] != "usage_update"
            || !update["used"].is_u64()
            || !update["size"].is_u64()
            || !update.as_object().is_some_and(|fields| {
                fields.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "sessionUpdate" | "used" | "size" | "cost" | "_meta"
                    )
                })
            })
        {
            return false;
        }
        self.idle_usage_left -= 1;
        self.options.update(update);
        true
    }

    pub(crate) fn run(&mut self, op: Operation, link: &mut impl Transport) -> Result<String> {
        self.run_observed(op, link, None)
    }

    pub(crate) fn run_observed(
        &mut self,
        op: Operation,
        link: &mut impl Transport,
        observation: Option<Observation<'_>>,
    ) -> Result<String> {
        let turn = if let Operation::AcpPrompt { cwd, prompt } = &op {
            Some(acp::Turn::new(cwd, prompt, observation))
        } else {
            None
        };
        let mut client = Client {
            link,
            context: self,
            remaining: if turn.is_some() { ACP_FRAMES } else { 8192 },
            text: String::new(),
            turn,
        };
        match op {
            Operation::AcpPrompt { cwd, prompt } => client.acp(cwd, prompt),
            _ => client.mcp(op),
        }
    }
}
