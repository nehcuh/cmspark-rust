//! Standalone text inference. Legacy string-based calls only accept literal loopback.
//! Remote calls require an in-memory approval bound to one TLS endpoint and credential.
/// Upper bound of the persisted chat preference shared with the extension.
pub const CHAT_OUTPUT_LIMIT_MAX: u64 = 393216;
mod endpoint;
mod protocol;
mod vision;
pub(crate) use vision::Picture;
#[cfg(feature = "native-runtime")]
mod tools;
#[cfg(all(test, feature = "native-runtime"))]
pub(crate) use tools::classify_raw_receipt;
#[cfg(all(test, feature = "native-runtime"))]
pub(crate) use tools::tests as tool_fixture;
#[cfg(feature = "native-runtime")]
pub(crate) use tools::{
    BOARD_RECHECK, BeforeRoundUpdate, DispatchOutcome, FinalResponseGate, MAX_TOOLS,
    OUTCOME_UNKNOWN_NOTICE, PreflightDenial, RECOVERABLE_LIMIT_EXCEEDED, ReceiptClassification,
    ScrollExpectation, ToolBudget, ToolDiagnostic, WALL_CLOCK_EXCEEDED,
    classify_raw_receipt_for_tool, classify_settled_receipt_for_tool, is_side_effect_tool,
    receipt_proves_not_dispatched, valid_create_tab_raw_data, valid_scroll_execution_evidence,
    validate_failure_receipt_schema,
};

use crate::transport::run;
#[cfg(feature = "native-runtime")]
pub(crate) use endpoint::Effort;
pub use endpoint::{Endpoint, Provider, validate_endpoint};
use http_body_util::{BodyExt, LengthLimitError, Limited};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::timeout;

pub const CANCELLED: &str = "已停止生成";
const BAD_ADDRESS: &str = "请填写本机地址，例如 http://127.0.0.1:8000/v1";
const BAD_RESPONSE: &str = "模型服务返回的格式不符合所选协议";
const SERVICE_ERROR: &str = "模型服务报告错误，请检查所选模型和服务状态";
const TOO_LARGE: &str = "模型服务返回的数据过大，已停止接收";
pub(crate) const TIMED_OUT: &str = "等待模型服务超时，请检查连接和模型状态";
const LOST_BODY: &str = "与模型服务的连接意外中断";

#[cfg(feature = "native-runtime")]
pub(crate) fn interrupted_request(error: &str) -> bool {
    matches!(
        error,
        LOST_BODY
            | endpoint::CONNECT
            | endpoint::LOCAL_CONNECT
            | crate::transport::CONNECT
            | crate::transport::NO_RESPONSE
            | crate::transport::HANDSHAKE
    )
}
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

#[derive(Clone, Copy)]
struct Cancellation<'a> {
    request: &'a AtomicBool,
    revoked: &'a AtomicBool,
}

impl Cancellation<'_> {
    fn stopped(self) -> bool {
        self.request.load(Ordering::Acquire) || self.revoked.load(Ordering::Acquire)
    }
    fn check(self) -> Result<(), String> {
        if self.stopped() {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }
}

fn parse(bytes: &[u8]) -> Result<Value, String> {
    // A gateway may close a truncated document with a valid HTTP length.
    // An unfinished value is a lost reply, never an executable tool call.
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|e| if e.is_eof() { LOST_BODY } else { BAD_RESPONSE })?;
    if !value["error"].is_null() {
        return Err(SERVICE_ERROR.into());
    }
    Ok(value)
}

pub fn models(base: &str) -> Result<Vec<String>, String> {
    models_with_key(base, "")
}

pub fn models_with_key(base: &str, key: &str) -> Result<Vec<String>, String> {
    Endpoint::local(base, key)?.models(Arc::default())
}

impl Endpoint {
    pub fn models(&self, cancel: Arc<AtomicBool>) -> Result<Vec<String>, String> {
        let cancel = self.cancellation(&cancel);
        run(|| cancel.check(), async {
            timeout(MODEL_TIMEOUT, async {
                let response = self.request(None, cancel).await?;
                let bytes = Limited::new(response.into_body(), MAX_REPLY)
                    .collect()
                    .await
                    .map_err(body_error)?
                    .to_bytes();
                let mut models = protocol::models(self.provider(), &parse(&bytes)?)?;
                models.retain(|id| !self.mentions_credential(id));
                Ok(models)
            })
            .await
            .map_err(|_| TIMED_OUT)?
        })
    }
}

fn body_error(error: Box<dyn std::error::Error + Send + Sync>) -> String {
    if error.is::<LengthLimitError>() {
        TOO_LARGE.into()
    } else {
        LOST_BODY.into()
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
        Self::checked(input, cached)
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
    on_delta: impl FnMut(String),
) -> Result<Option<CacheRead>, String> {
    Endpoint::local(base, key)?.stream_measured(model, messages, cancel, request_usage, on_delta)
}

impl Endpoint {
    pub fn stream_measured(
        &self,
        model: &str,
        messages: Vec<Value>,
        cancel: Arc<AtomicBool>,
        request_usage: bool,
        on_delta: impl FnMut(String),
    ) -> Result<Option<CacheRead>, String> {
        self.stream_with_text_limit(model, messages, cancel, request_usage, None, on_delta)
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn stream_measured_with_deadline(
        &self,
        model: &str,
        messages: Vec<Value>,
        cancel: Arc<AtomicBool>,
        request_usage: bool,
        deadline: std::time::Instant,
        on_delta: impl FnMut(String),
    ) -> Result<Option<CacheRead>, String> {
        self.stream_response::<false>(
            model,
            (messages, vec![]),
            cancel,
            request_usage,
            None,
            Some(deadline),
            on_delta,
        )
    }

    /// An optional tighter limit applies to decoded UTF-8 across all provider
    /// parts. Failing inside the decoder drops the response and the connection
    /// task via run(), without setting the caller's cancellation flag.
    pub(crate) fn stream_with_text_limit(
        &self,
        model: &str,
        messages: Vec<Value>,
        cancel: Arc<AtomicBool>,
        request_usage: bool,
        text_limit: Option<(usize, &'static str)>,
        on_delta: impl FnMut(String),
    ) -> Result<Option<CacheRead>, String> {
        self.stream_content(
            model,
            (messages, vec![]),
            cancel,
            request_usage,
            text_limit,
            on_delta,
        )
    }
    pub(crate) fn stream_content(
        &self,
        model: &str,
        content: (Vec<Value>, Vec<Picture>),
        cancel: Arc<AtomicBool>,
        request_usage: bool,
        text_limit: Option<(usize, &'static str)>,
        on_delta: impl FnMut(String),
    ) -> Result<Option<CacheRead>, String> {
        self.stream_response::<false>(
            model,
            content,
            cancel,
            request_usage,
            text_limit,
            None,
            on_delta,
        )
    }

    /// A local screenshot translation can finish on a validated stop event.
    /// Regular chat still reads trailing usage before [DONE] or EOF.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn stream_screenshot(
        &self,
        model: &str,
        content: (Vec<Value>, Vec<Picture>),
        cancel: Arc<AtomicBool>,
        request_usage: bool,
        text_limit: Option<(usize, &'static str)>,
        on_delta: impl FnMut(String),
    ) -> Result<Option<CacheRead>, String> {
        if self.provider() != Provider::Local {
            return Err("截图翻译仅支持本机模型。".into());
        }
        self.stream_response::<true>(
            model,
            content,
            cancel,
            request_usage,
            text_limit,
            None,
            on_delta,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn stream_response<const FINISH_ON_STOP: bool>(
        &self,
        model: &str,
        content: (Vec<Value>, Vec<Picture>),
        cancel: Arc<AtomicBool>,
        request_usage: bool,
        text_limit: Option<(usize, &'static str)>,
        deadline: Option<std::time::Instant>,
        mut on_delta: impl FnMut(String),
    ) -> Result<Option<CacheRead>, String> {
        let (messages, pictures) = content;
        let cancel = self.cancellation(&cancel);
        run(|| cancel.check(), async {
            let mut payload = self.payload(model, messages, request_usage)?;
            self.apply_chat_limit(&mut payload);
            #[cfg(feature = "native-runtime")]
            self.apply_effort(model, &mut payload);
            let limit = if pictures.is_empty() {
                MAX_REQUEST
            } else {
                vision::attach(self.provider(), &mut payload, pictures)?;
                12 * 1024 * 1024
            };
            let bytes = serde_json::to_vec(&payload).map_err(|_| "无法编码对话")?;
            drop(payload);
            if bytes.len() > limit {
                return Err("对话过长，请精简内容或新建对话".into());
            }
            let req_timeout = match deadline {
                Some(dl) => {
                    let rem = dl.saturating_duration_since(std::time::Instant::now());
                    if rem.is_zero() {
                        return Err("本轮执行时间超出时间上限，已停止。".into());
                    }
                    IDLE_TIMEOUT.min(rem)
                }
                None => IDLE_TIMEOUT,
            };
            let response = timeout(req_timeout, self.request(Some((model, bytes)), cancel))
                .await
                .map_err(|_| {
                    if req_timeout < IDLE_TIMEOUT {
                        "本轮执行时间超出时间上限，已停止。"
                    } else {
                        TIMED_OUT
                    }
                })??;
            // Local gateways sometimes mislabel SSE as JSON, or omit Content-Type.
            let mut json_mode = None;
            let mut body = Limited::new(response.into_body(), MAX_STREAM);
            let mut json_bytes = Vec::new();
            let mut events = Events::default();
            let mut answer = Answer {
                provider: self.provider(),
                google_usage: self.google_usage(),
                finish_on_stop: FINISH_ON_STOP,
                text_limit,
                ..Answer::default()
            };
            // Native provider frames can contain several text parts. A stop from
            // the first callback must suppress remaining parts in the same packet.
            let mut emit = |text: String| {
                if !cancel.stopped() {
                    on_delta(text);
                }
            };
            let mut consume = |data: &[u8]| {
                cancel.check()?;
                #[cfg(test)]
                if let Some(probe) = &self.live_probe {
                    probe.response(data);
                }
                answer.consume(data, &mut emit)
            };
            while let Some(frame) = {
                let frame_timeout = match deadline {
                    Some(dl) => {
                        let rem = dl.saturating_duration_since(std::time::Instant::now());
                        if rem.is_zero() {
                            return Err("本轮执行时间超出时间上限，已停止。".into());
                        }
                        IDLE_TIMEOUT.min(rem)
                    }
                    None => IDLE_TIMEOUT,
                };
                timeout(frame_timeout, body.frame()).await.map_err(|_| {
                    if frame_timeout < IDLE_TIMEOUT {
                        "本轮执行时间超出时间上限，已停止。"
                    } else {
                        TIMED_OUT
                    }
                })?
            } {
                cancel.check()?;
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
                #[cfg(test)]
                if let Some(probe) = &self.live_probe {
                    probe.response(&json_bytes);
                }
                let value = parse(&json_bytes)?;
                answer.complete_json(&value, &mut emit)?;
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
}

#[derive(Default)]
struct Answer {
    provider: Provider,
    google_usage: bool,
    claude: protocol::Claude,
    bytes: usize,
    text_limit: Option<(usize, &'static str)>,
    finish_on_stop: bool,
    stopped: bool,
    cache: Option<CacheRead>,
}

impl Answer {
    fn consume(&mut self, data: &[u8], on_delta: &mut impl FnMut(String)) -> Result<bool, String> {
        if data.trim_ascii() == b"[DONE]" {
            return match self.provider {
                // Legacy loopback adapters may use only [DONE]. A remote
                // gateway can send that marker even after its upstream failed.
                Provider::Local => Ok(true),
                Provider::OpenAi | Provider::Gemini if self.stopped => Ok(true),
                Provider::OpenAi => Err("连接提前结束，回复可能不完整".into()),
                _ => Err(BAD_RESPONSE.into()),
            };
        }
        let value = parse(data)?;
        match self.provider {
            Provider::Local | Provider::OpenAi => self.append(&value, on_delta)?,
            Provider::Anthropic => return self.claude_event(&value, on_delta),
            Provider::Responses => return self.responses_event(&value, on_delta),
            Provider::Gemini => self.gemini(&value, on_delta)?,
        }
        Ok(self.finish_on_stop && self.stopped)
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
        if (self.provider == Provider::OpenAi || self.finish_on_stop)
            && (choices.len() != 1 || choice.get("index").is_some_and(|index| index != 0))
        {
            return Err(BAD_RESPONSE.into());
        }
        let delta = choice
            .get("delta")
            .or_else(|| choice.get("message"))
            .filter(|v| !v.is_null());
        if delta.is_none() && choice["finish_reason"].is_null() {
            return Err(BAD_RESPONSE.into());
        }
        if let Some(v) = delta {
            // Text-only callers cannot complete a pending tool call. Some
            // gateways emit [DONE] even when they omit finish_reason.
            if !(v.is_object() && (v["content"].is_string() || v["content"].is_null()))
                || (!v["tool_calls"].is_null()
                    && !v["tool_calls"].as_array().is_some_and(Vec::is_empty))
                || !v["function_call"].is_null()
                || (!v["refusal"].is_null() && v["refusal"] != "")
            {
                return Err(BAD_RESPONSE.into());
            }
        }
        if let Some(text) = delta
            .and_then(|v| v["content"].as_str())
            .filter(|t| !t.is_empty())
        {
            self.text(text, on_delta)?;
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
