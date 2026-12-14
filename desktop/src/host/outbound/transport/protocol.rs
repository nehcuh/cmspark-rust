//! MCP 2025-11-25 lifecycle with an authenticated, uncached tools/list.
//! Handle cancellation and pings while the user decides on a browser action.
use super::*;
use std::collections::HashSet;

const LATEST: &str = "2025-11-25";
pub(super) const MAX_IDS: usize = 16384;

pub(super) fn valid_params(method: &str, params: &Value) -> bool {
    let Some(fields) = params.as_object() else {
        return false;
    };
    if method != "tools/call" {
        return fields.is_empty();
    }
    // Check the union of supported schemas only. The host enforces
    // the live grant and page selection again on every request.
    fields.len() == 2 && super::super::catalog::parse(params, true).is_ok()
}

fn ack(id: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}
fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn valid_id(id: &Value) -> bool {
    id.is_i64()
        || id.is_u64()
        || id
            .as_str()
            .is_some_and(|s| !s.is_empty() && s.len() <= MAX_ID && !s.chars().any(char::is_control))
}

#[derive(Default, PartialEq)]
enum Stage {
    #[default]
    New,
    Negotiated,
    Active,
}

struct Pending {
    id: Value,
    cancel: Arc<AtomicBool>,
    selecting: bool,
}

// While a browser call is pending its own socket detects disconnects.
// Between calls the desktop needs a signal that the sharing process still
// exists, even if stdin is blocked or the client was killed without EOF.
// Never start a timer for idle, unshared MCP sessions.
struct Presence {
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    worker: thread::JoinHandle<()>,
}

impl Presence {
    fn start(client: Arc<Client>) -> Option<Self> {
        let paused = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let busy = paused.clone();
        let closed = stop.clone();
        let worker = thread::Builder::new()
            .name("mcp-presence".into())
            .spawn(move || {
                loop {
                    thread::park_timeout(Duration::from_secs(2));
                    if closed.load(Ordering::Acquire) {
                        break;
                    }
                    if busy.load(Ordering::Acquire) {
                        continue;
                    }
                    let status = client.request("status", json!({}), &closed);
                    if !status.is_ok_and(|s| s["task_active"] == true) {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            paused,
            stop,
            worker,
        })
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.worker.thread().unpark();
    }
}

#[derive(Default)]
pub(super) struct Rpc {
    stage: Stage,
    seen: HashSet<String>,
    pending: Option<Pending>,
    presence: Option<Presence>,
}

impl Rpc {
    pub(super) fn process(
        &mut self,
        client: &Arc<Client>,
        tx: SyncSender<Input>,
        rx: mpsc::Receiver<Input>,
        mut write: impl FnMut(&Value) -> Result<()>,
    ) -> Result<()> {
        while let Ok(item) = rx.recv() {
            let response = match item {
                Input::End => break,
                Input::Frame(Err(())) => Some(error(&Value::Null, -32700, "Parse error")),
                Input::Frame(Ok(frame)) => self.frame(client, &tx, frame),
                Input::Done(id, answer) => {
                    let Some(p) = self.pending.take() else {
                        continue;
                    };
                    if p.id != id || p.cancel.load(Ordering::Acquire) {
                        self.presence = None;
                        continue;
                    }
                    if p.selecting && answer.as_ref().is_ok_and(|v| v["isError"] == false) {
                        self.presence = Presence::start(client.clone());
                    } else if let Some(active) = &self.presence {
                        active.paused.store(false, Ordering::Release);
                    }
                    Some(match answer {
                        Ok(result) => ack(&id, result),
                        Err(reason) => ack(
                            &id,
                            json!({"isError":true,"content":[{"type":"text","text":reason}]}),
                        ),
                    })
                }
            };
            if let Some(value) = response {
                write(&value)?;
            }
        }
        Ok(())
    }

    pub(super) fn shutdown(&mut self, client: &Client) {
        self.presence = None;
        if let Some(p) = self.pending.take() {
            p.cancel.store(true, Ordering::Release);
        }
        if self.stage != Stage::New {
            let _ = client.simple("close");
        }
    }

    fn frame(
        &mut self,
        client: &Arc<Client>,
        tx: &SyncSender<Input>,
        mut frame: Value,
    ) -> Option<Value> {
        let method = frame["method"].as_str().unwrap_or_default().to_owned();
        if frame["jsonrpc"] != "2.0"
            || method.is_empty()
            || frame.get("result").is_some()
            || frame.get("error").is_some()
        {
            return Some(error(&Value::Null, -32600, "Invalid Request"));
        }
        if frame.get("id").is_none() {
            match method.as_str() {
                "notifications/initialized" if self.stage == Stage::Negotiated => {
                    self.stage = Stage::Active
                }
                "notifications/cancelled"
                    if let Some(p) = &self.pending
                        && frame["params"]["requestId"] == p.id =>
                {
                    p.cancel.store(true, Ordering::Release)
                }
                _ => (),
            }
            return None;
        }
        let id = frame["id"].take();
        if !valid_id(&id) {
            return Some(error(&Value::Null, -32600, "Invalid Request id"));
        }
        // Bounded replay memory. Never evict an old id and make it executable
        // again in the same session.
        if self.seen.len() >= MAX_IDS {
            return Some(error(
                &id,
                -32002,
                "请重新连接助手，当前会话已达到请求上限。",
            ));
        }
        if !self.seen.insert(id.to_string()) {
            return Some(error(&id, -32600, "Duplicate request id"));
        }
        let mut params = frame
            .as_object_mut()?
            .remove("params")
            .unwrap_or_else(|| json!({}));
        let Some(fields) = params.as_object_mut() else {
            return Some(error(&id, -32602, "Invalid params"));
        };
        if fields.remove("_meta").is_some_and(|v| !v.is_object()) {
            return Some(error(&id, -32602, "Invalid metadata"));
        }
        let invalid = || Some(error(&id, -32602, "Invalid params"));
        let reply = match method.as_str() {
            "initialize" if self.stage == Stage::New => {
                let Some(version) = params["protocolVersion"].as_str().filter(|v| !v.is_empty())
                else {
                    return invalid();
                };
                if params.get("capabilities").is_some_and(|v| !v.is_object())
                    || params.get("clientInfo").is_some_and(|v| !v.is_object())
                {
                    return invalid();
                }
                // Caller-supplied clientInfo is informational, never identity.
                if let Err(reason) = client.simple("status") {
                    return Some(error(&id, -32001, &reason));
                }
                self.stage = Stage::Negotiated;
                let version = match version {
                    "2024-11-05" | "2025-03-26" | "2025-06-18" => version,
                    _ => LATEST,
                };
                ack(
                    &id,
                    json!({"protocolVersion":version,"capabilities":{"tools":{"listChanged":false}},
                    "serverInfo":{"name":"cmspark","version":env!("CARGO_PKG_VERSION")}}),
                )
            }
            "initialize" => error(&id, -32600, "Already initialized"),
            "ping" => ack(&id, json!({})),
            _ if self.stage != Stage::Active => error(&id, -32002, "MCP session not initialized"),
            "tools/list" => {
                if !valid_params(&method, &params) {
                    return invalid();
                }
                match client.simple("tools/list") {
                    Ok(result) => ack(&id, result),
                    Err(reason) => error(&id, -32001, &reason),
                }
            }
            "tools/call" => {
                fields.entry("arguments").or_insert_with(|| json!({}));
                if !valid_params(&method, &params) {
                    return invalid();
                }
                if self.pending.is_some() {
                    return Some(error(&id, -32003, "前一个操作尚未核实，请等待确认或停止。"));
                }
                let cancel = Arc::new(AtomicBool::new(false));
                let pending = Pending {
                    id: id.clone(),
                    cancel: cancel.clone(),
                    selecting: params["name"] == "cmspark__list_tabs",
                };
                let tx = tx.clone();
                let client = client.clone();
                let call_id = id.clone();
                if thread::Builder::new()
                    .name("mcp-tool".into())
                    .spawn(move || {
                        let answer = client.request("tools/call", params, &cancel);
                        let _ = tx.send(Input::Done(call_id, answer));
                    })
                    .is_err()
                {
                    return Some(error(&id, -32603, OFFLINE));
                }
                if let Some(active) = &self.presence {
                    active.paused.store(true, Ordering::Release);
                }
                self.pending = Some(pending);
                return None;
            }
            _ => error(&id, -32601, "Method not found"),
        };
        Some(reply)
    }
}
