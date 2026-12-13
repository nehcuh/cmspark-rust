//! One user-initiated exchange. Never advertise filesystem, sampler, or terminal access.
//! A server cannot turn its response into permission to start another action.
use crate::Result;
use serde_json::{Value, json};
pub mod http;
mod mcp;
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
    serial: u64,
    remaining: usize,
    text: String,
}
fn control_reply(op: &str, token: &Value) -> Result<Value> {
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
        self.serial += 1;
        let id = self.serial;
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
        let info=self.request("initialize",json!({"protocolVersion":1,"clientCapabilities":{},"clientInfo":{"name":"CMspark","version":version()}}),None)?;
        if info["protocolVersion"] != 1 {
            return Err("智能体未协商 ACP v1".into());
        }
        let created = self.request("session/new", json!({"cwd":cwd,"mcpServers":[]}), None)?;
        let id = created["sessionId"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 1024)
            .ok_or(BAD)?;
        let result = self.request(
            "session/prompt",
            json!({"sessionId":id,"prompt":[{"type":"text","text":prompt}]}),
            Some(id),
        )?;
        if result["stopReason"] != "end_turn" || self.text.trim().is_empty() {
            return Err("智能体未正常返回完整的文本答复。".into());
        }
        Ok(std::mem::take(&mut self.text))
    }
}
fn version() -> &'static str {
    option_env!("CMSPARK_NATIVE_VERSION").unwrap_or("dev")
}
pub fn run(op: Operation, link: &mut impl Transport) -> Result<String> {
    let mut client = Client {
        link,
        serial: 0,
        remaining: 8192,
        text: String::new(),
    };
    match op {
        Operation::AcpPrompt { cwd, prompt } => client.acp(cwd, prompt),
        _ => client.mcp(op),
    }
}
