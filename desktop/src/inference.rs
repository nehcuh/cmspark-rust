//! OpenAI-compatible text inference for the standalone desktop client.
//! Call on a worker thread. No shared runtime, proxy, redirects, retries or credential store.
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Incoming},
    client::conn::http1,
    header::{ACCEPT, AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST, HeaderValue},
};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{net::TcpStream, runtime, time::timeout};

pub const CANCELLED: &str = "已停止生成";
const BAD_ADDRESS: &str = "请填写本机地址，例如 http://127.0.0.1:8000/v1";
const BAD_RESPONSE: &str = "本机服务返回的格式不符合 OpenAI 接口规范";
const SERVICE_ERROR: &str = "本机服务报告错误，请检查所选模型和服务状态";
const TOO_LARGE: &str = "本机模型返回的数据过大，已停止接收";
const TIMED_OUT: &str = "等待本机服务超时，请检查模型是否已加载";
const MAX_REQUEST: usize = 4 * 1024 * 1024;
const MAX_REPLY: usize = 2 * 1024 * 1024;
const MAX_EVENT: usize = 1024 * 1024;
const MAX_STREAM: usize = 16 * 1024 * 1024;
const MODEL_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE_TIMEOUT: Duration = Duration::from_secs(180);

pub fn validate_base(base: &str) -> Result<(), String> {
    address(base).map(|_| ())
}

// Parse once, then hand exactly that socket address to both TCP and Host.
// No hostname resolution or URL normalization can change the destination.
fn address(base: &str) -> Result<SocketAddr, String> {
    let base = base.strip_prefix("http://").ok_or(BAD_ADDRESS)?;
    let (authority, path) = base.split_once('/').unwrap_or((base, ""));
    let (host, port) = authority.rsplit_once(':').ok_or(BAD_ADDRESS)?;
    if !matches!(host, "127.0.0.1" | "[::1]")
        || !matches!(path, "" | "v1" | "v1/")
        || !port.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(BAD_ADDRESS.into());
    }
    let addr: SocketAddr = authority.parse().map_err(|_| BAD_ADDRESS)?;
    if addr.port() == 0 {
        return Err(BAD_ADDRESS.into());
    }
    Ok(addr)
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}

// Keep the same future pinned across timeouts. Dropping this runtime on cancellation
// also drops the connection task, even before headers arrive or between SSE frames.
fn run<T>(cancel: &AtomicBool, work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    check_cancel(cancel)?;
    if runtime::Handle::try_current().is_ok() {
        return Err("请从独立工作线程调用本机服务".into());
    }
    let runtime = runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|_| "无法启动本机服务连接")?;
    runtime.block_on(async {
        let mut work = std::pin::pin!(work);
        loop {
            let result = timeout(Duration::from_millis(40), &mut work).await;
            check_cancel(cancel)?;
            if let Ok(result) = result {
                return result;
            }
        }
    })
}

async fn request(
    base: &str,
    key: &str,
    body: Option<Vec<u8>>,
) -> Result<Response<Incoming>, String> {
    let addr = address(base)?;
    let mut request = Request::builder()
        .header(HOST, addr.to_string())
        .header(CONNECTION, "close");
    if !key.is_empty() {
        if key.len() > 4096 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err("API Key 格式无效".into());
        }
        let mut value =
            HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| "API Key 格式无效")?;
        value.set_sensitive(true);
        request = request.header(AUTHORIZATION, value);
    }
    let request = match body {
        Some(bytes) => request
            .method("POST")
            .uri("/v1/chat/completions")
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "text/event-stream, application/json")
            .body(Full::new(Bytes::from(bytes))),
        None => request
            .uri("/v1/models")
            .header(ACCEPT, "application/json")
            .body(Full::new(Bytes::new())),
    }
    .map_err(|_| "无法创建本机服务请求")?;
    let socket = TcpStream::connect(addr)
        .await
        .map_err(|_| "连接失败，请确认本机模型服务已启动且端口正确")?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(socket))
        .await
        .map_err(|_| "无法与本机服务建立 HTTP 连接")?;
    tokio::spawn(connection);
    let response = sender
        .send_request(request)
        .await
        .map_err(|_| "本机服务未响应")?;
    // Never relay arbitrary response bodies (which may echo prompts or credentials).
    match response.status() {
        StatusCode::OK => Ok(response),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Err("请填写或检查本机服务的 API Key".into())
        }
        StatusCode::NOT_FOUND => Err("找不到接口或模型，请检查服务地址和模型名称".into()),
        status if status.is_redirection() => Err("为保护对话隐私，已拒绝服务重定向".into()),
        status => Err(format!("本机服务请求失败（HTTP {}）", status.as_u16())),
    }
}

fn parse(bytes: &[u8]) -> Result<Value, String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| BAD_RESPONSE)?;
    if !value["error"].is_null() {
        return Err(SERVICE_ERROR.into());
    }
    Ok(value)
}

pub fn models(base: &str) -> Result<Vec<String>, String> {
    models_with_key(base, "")
}

pub fn models_with_key(base: &str, key: &str) -> Result<Vec<String>, String> {
    run(&AtomicBool::new(false), async {
        timeout(MODEL_TIMEOUT, async {
            let response = request(base, key, None).await?;
            let bytes = Limited::new(response.into_body(), MAX_REPLY)
                .collect()
                .await
                .map_err(body_error)?
                .to_bytes();
            let json = parse(&bytes)?;
            let items = json["data"].as_array().ok_or(BAD_RESPONSE)?;
            let mut seen = HashSet::new();
            let mut names = Vec::new();
            for item in items {
                let id = item["id"].as_str().ok_or(BAD_RESPONSE)?;
                if !valid_model(id) {
                    return Err(BAD_RESPONSE.into());
                }
                if seen.insert(id) {
                    names.push(id.to_owned());
                }
            }
            Ok(names)
        })
        .await
        .map_err(|_| TIMED_OUT)?
    })
}

fn body_error(error: Box<dyn std::error::Error + Send + Sync>) -> String {
    if error.is::<LengthLimitError>() {
        TOO_LARGE.into()
    } else {
        "与本机服务的连接意外中断".into()
    }
}

fn valid_model(model: &str) -> bool {
    !model.trim().is_empty() && model.len() <= 512 && !model.contains(char::is_control)
}

pub fn stream(
    base: &str,
    model: &str,
    messages: Vec<Value>,
    cancel: Arc<AtomicBool>,
    on_delta: impl FnMut(String),
) -> Result<(), String> {
    stream_with_key(base, "", model, messages, cancel, on_delta)
}

pub fn stream_with_key(
    base: &str,
    key: &str,
    model: &str,
    messages: Vec<Value>,
    cancel: Arc<AtomicBool>,
    on_delta: impl FnMut(String),
) -> Result<(), String> {
    stream_measured(base, key, model, messages, cancel, false, on_delta).map(|_| ())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheRead {
    pub input: u64,
    pub cached: u64,
}

impl CacheRead {
    fn parse(usage: &Value) -> Option<Self> {
        if usage["magpie_cache_unknown"] == true {
            return None;
        }
        let input = usage["prompt_tokens"].as_u64()?;
        let cached = usage["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .or_else(|| usage["prompt_cache_hit_tokens"].as_u64())?;
        (cached <= input && input < (1 << 53)).then_some(Self { input, cached })
    }
}

// Request extra stream fields only when the user has opted in. Always accept
// passive usage from servers that report it. A rejected request is never replayed.
pub fn stream_measured(
    base: &str,
    key: &str,
    model: &str,
    messages: Vec<Value>,
    cancel: Arc<AtomicBool>,
    request_usage: bool,
    mut on_delta: impl FnMut(String),
) -> Result<Option<CacheRead>, String> {
    run(&cancel, async {
        if !valid_model(model) {
            return Err("请先选择本机模型".into());
        }
        if messages.is_empty() {
            return Err("请先输入消息".into());
        }
        let mut payload = json!({"model":model, "stream":true});
        if request_usage {
            payload["stream_options"] = json!({"include_usage":true});
        }
        payload["messages"] = Value::Array(messages);
        let bytes = serde_json::to_vec(&payload).map_err(|_| "无法编码对话")?;
        drop(payload);
        if bytes.len() > MAX_REQUEST {
            return Err("对话过长，请精简内容或新建对话".into());
        }
        let response = timeout(IDLE_TIMEOUT, request(base, key, Some(bytes)))
            .await
            .map_err(|_| TIMED_OUT)??;
        // Local gateways sometimes mislabel SSE as JSON, or omit Content-Type.
        let mut json_mode = None;
        let mut body = Limited::new(response.into_body(), MAX_STREAM);
        let mut json_bytes = Vec::new();
        let mut events = Events::default();
        let mut answer = Answer::default();
        let mut consume = |data: &[u8]| {
            check_cancel(&cancel)?;
            answer.consume(data, &mut on_delta)
        };
        while let Some(frame) = timeout(IDLE_TIMEOUT, body.frame())
            .await
            .map_err(|_| TIMED_OUT)?
        {
            check_cancel(&cancel)?;
            let Ok(bytes) = frame.map_err(body_error)?.into_data() else {
                continue;
            };
            if json_mode.is_none() {
                json_mode = bytes.trim_ascii_start().first().map(|b| *b == b'{');
            }
            if json_mode == Some(true) {
                if json_bytes.len() + bytes.len() > MAX_REPLY + MAX_EVENT {
                    return Err(TOO_LARGE.into());
                }
                json_bytes.extend_from_slice(&bytes);
            } else if events.push(&bytes, &mut consume)? {
                return answer.finish();
            }
        }
        if json_mode == Some(true) {
            let value = parse(&json_bytes)?;
            if !value["choices"][0]["message"].is_object() {
                return Err(BAD_RESPONSE.into());
            }
            answer.append(&value, &mut on_delta)?;
            return answer.finish();
        }
        // Some local servers close after finish_reason or omit the final blank line.
        // A partial response without either completion marker is never a success.
        if events.push(b"\n\n", &mut consume)? || answer.stopped {
            answer.finish()
        } else {
            Err("连接提前结束，回复可能不完整".into())
        }
    })
}

#[derive(Default)]
struct Answer {
    bytes: usize,
    stopped: bool,
    cache: Option<CacheRead>,
}

impl Answer {
    fn consume(&mut self, data: &[u8], on_delta: &mut impl FnMut(String)) -> Result<bool, String> {
        if data.trim_ascii() == b"[DONE]" {
            return Ok(true);
        }
        self.append(&parse(data)?, on_delta)?;
        Ok(false)
    }

    fn append(&mut self, value: &Value, on_delta: &mut impl FnMut(String)) -> Result<(), String> {
        // Cumulative snapshots describe one request, including a final choices: [].
        if !value["usage"].is_null() {
            self.cache = CacheRead::parse(&value["usage"]);
        }
        let choices = value["choices"].as_array().ok_or(BAD_RESPONSE)?;
        let Some(choice) = choices.first() else {
            return Ok(()); // usage-only chunk
        };
        let delta = choice
            .get("delta")
            .or_else(|| choice.get("message"))
            .filter(|v| !v.is_null());
        if delta.is_none() && choice["finish_reason"].is_null() {
            return Err(BAD_RESPONSE.into());
        }
        if let Some(v) = delta
            && !(v.is_object() && (v["content"].is_string() || v["content"].is_null()))
        {
            return Err(BAD_RESPONSE.into());
        }
        if let Some(text) = delta
            .and_then(|v| v["content"].as_str())
            .filter(|t| !t.is_empty())
        {
            if self.stopped {
                return Err(BAD_RESPONSE.into());
            }
            self.bytes += text.len();
            if self.bytes > MAX_REPLY {
                return Err(TOO_LARGE.into());
            }
            on_delta(text.to_owned());
        }
        match &choice["finish_reason"] {
            Value::Null => {}
            Value::String(reason) if reason == "stop" => self.stopped = true,
            Value::String(reason) if reason == "length" => {
                return Err("已达模型长度上限，回复可能不完整".into());
            }
            _ => return Err("模型提前停止，回复可能不完整".into()),
        }
        Ok(())
    }

    fn finish(self) -> Result<Option<CacheRead>, String> {
        if self.bytes == 0 {
            Err("模型没有返回文本，请检查所选模型".into())
        } else {
            Ok(self.cache)
        }
    }
}

// Interpret SSE only after collecting raw bytes through the end of each line.
// Neither TCP reads nor HTTP chunks are guaranteed to preserve UTF-8 boundaries.
#[derive(Default)]
struct Events {
    line: Vec<u8>,
    data: Vec<u8>,
    cr: bool,
    error: bool,
}

impl Events {
    fn push(
        &mut self,
        bytes: &[u8],
        consume: &mut impl FnMut(&[u8]) -> Result<bool, String>,
    ) -> Result<bool, String> {
        for &b in bytes {
            let cr = std::mem::replace(&mut self.cr, b == b'\r');
            if cr && b == b'\n' {
                continue;
            }
            if b != b'\n' && b != b'\r' {
                if self.line.len() + self.data.len() >= MAX_EVENT {
                    return Err(TOO_LARGE.into());
                }
                self.line.push(b);
                continue;
            }
            if self.line.is_empty() {
                if self.error {
                    return Err(SERVICE_ERROR.into());
                }
                if !self.data.is_empty() && consume(&self.data)? {
                    return Ok(true);
                }
                self.data.clear();
                continue;
            }
            if let Some(data) = self.line.strip_prefix(b"data:") {
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                self.data
                    .extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
            } else if let Some(event) = self.line.strip_prefix(b"event:") {
                self.error = event.trim_ascii() == b"error";
            }
            self.line.clear();
        }
        Ok(false)
    }
}

#[cfg(test)]
#[path = "inference/tests.rs"]
pub(crate) mod tests;
