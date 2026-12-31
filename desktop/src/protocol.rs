//! Each request is a separate user approval, even on a retained stdio link.
//! Never advertise filesystem, sampler, or terminal access.
//! A server cannot turn its response into permission to start another action.
use crate::Result;
use serde_json::{Value, json};
pub mod http;
mod mcp;
pub(crate) use mcp::{accepts, prompt_args, public_item};
#[cfg(test)]
mod tests;

pub trait Transport {
    fn negotiated(&mut self, _version: &str) -> Result<()> {
        Ok(())
    }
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
const BAD: &str = "服务协议或响应不符合预期，操作可能已生效，请核对。";
const LIMIT: &str = "服务响应超出限制";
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
}
// Only this state crosses an approved turn boundary. Do not retain returned
// content, server instructions or tool declarations in the client.
#[derive(Default)]
pub(crate) struct Context {
    serial: u64,
    established: Option<Established>,
    idle_usage_left: u8,
}
enum Established {
    Mcp([bool; 3]),
    Acp { cwd: String, id: String },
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
                if let Some(token) = frame.get("id") {
                    let response = control_reply(op, token)?;
                    self.link.send(&response)?;
                } else if matches!(op, "session/update" | "session/update_session") {
                    let packet = &frame["params"];
                    if session.is_none() || packet["sessionId"].as_str() != session {
                        return Err(BAD.into());
                    }
                    let update = &packet["update"];
                    if update["sessionUpdate"] == "agent_message_chunk"
                        && update["content"]["type"] == "text"
                    {
                        let chunk = update["content"]["text"].as_str().ok_or(BAD)?;
                        if self.text.len() + chunk.len() > 1024 * 1024 {
                            return Err(LIMIT.into());
                        }
                        self.text.push_str(chunk);
                    }
                }
                continue;
            }
            if frame["id"].as_u64() != Some(id) {
                return Err(BAD.into());
            }
            if frame.get("error").is_some() {
                return Err("服务拒绝了请求或报告错误。".into());
            }
            if !frame["result"].is_object() {
                return Err(BAD.into());
            }
            return Ok(frame["result"].clone());
        }
        Err(LIMIT.into())
    }
    fn acp(&mut self, cwd: String, prompt: String) -> Result<String> {
        let id = match &self.context.established {
            Some(Established::Acp { cwd: path, id }) if &cwd == path => id.clone(),
            Some(_) => return Err(BAD.into()),
            None => {
                let info=self.request("initialize",json!({"protocolVersion":1,"clientCapabilities":{},"clientInfo":{"name":"CMspark","version":version()}}),None)?;
                if info["protocolVersion"] != 1 {
                    return Err("智能体未协商 ACP v1".into());
                }
                let created =
                    self.request("session/new", json!({"cwd":cwd,"mcpServers":[]}), None)?;
                let id = created["sessionId"]
                    .as_str()
                    .filter(|v| !v.is_empty() && v.len() <= 1024)
                    .ok_or(BAD)?
                    .to_owned();
                self.context.established = Some(Established::Acp {
                    cwd,
                    id: id.clone(),
                });
                id
            }
        };
        let result = self.request(
            "session/prompt",
            json!({"sessionId":id,"prompt":[{"type":"text","text":prompt}]}),
            Some(&id),
        )?;
        if result["stopReason"] != "end_turn" || self.text.trim().is_empty() {
            return Err("智能体未正常返回完整的文本答复。".into());
        }
        self.context.idle_usage_left = IDLE_USAGE_LIMIT;
        Ok(std::mem::take(&mut self.text))
    }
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
        true
    }

    pub(crate) fn run(&mut self, op: Operation, link: &mut impl Transport) -> Result<String> {
        let mut client = Client {
            link,
            context: self,
            remaining: 8192,
            text: String::new(),
        };
        match op {
            Operation::AcpPrompt { cwd, prompt } => client.acp(cwd, prompt),
            _ => client.mcp(op),
        }
    }
}
