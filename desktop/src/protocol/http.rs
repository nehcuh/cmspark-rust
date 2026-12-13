//! A fresh Streamable HTTP session per approved MCP operation.
//! POSTs carry only protocol data. There is no ambient authentication, automatic
//! redirect, login, retry, reconnect, or request replay on a lost response.
use super::{BAD, LIMIT, Operation, Result, Transport, Value};
use crate::transport::{self, TlsTarget};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{ACCEPT, AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST, HeaderValue},
};
use std::{
    net::SocketAddr,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use tokio::net::TcpStream;
const INVALID: &str =
    "请填写完整的 HTTPS 服务地址，或使用带端口的本机回环 HTTP 地址。不能包含账号、查询参数或片段。";
const LOST: &str = "服务连接中断或响应不完整。操作可能已经生效，请核对后再决定是否重试。";
const CLOSED: &str = "请求已停止或超时，已发出的操作无法撤回。";
const SESSION: &str = "mcp-session-id";
const BUDGET: usize = 1024 * 1024;

enum Route {
    Local(SocketAddr),
    Remote(TlsTarget),
}
pub(crate) struct Destination {
    authority: String,
    path: String,
    route: Route,
    authorization: Option<HeaderValue>,
}
impl Destination {
    pub(crate) fn parse(base: &str) -> Result<Self> {
        if base.len() > 2048 {
            return Err(INVALID.into());
        }
        let (route, authority, raw) = if let Some(rest) = base.strip_prefix("http://") {
            let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
            let addr: SocketAddr = authority.parse().map_err(|_| INVALID)?;
            if !matches!(addr.ip(),std::net::IpAddr::V4(a) if a==std::net::Ipv4Addr::LOCALHOST)
                && !matches!(addr.ip(),std::net::IpAddr::V6(a) if a==std::net::Ipv6Addr::LOCALHOST)
            {
                return Err(INVALID.into());
            }
            if addr.port() == 0
                || authority != addr.to_string()
                || rest.contains("//")
                || transport::clean_path(path).is_none()
            {
                return Err(INVALID.into());
            }
            (Route::Local(addr), authority, path)
        } else {
            let (target, authority, _) = transport::https_destination(base).ok_or(INVALID)?;
            let raw = base["https://".len() + authority.len()..]
                .strip_prefix('/')
                .unwrap_or("");
            (Route::Remote(target), authority, raw)
        };
        Ok(Self {
            route,
            authority: authority.to_owned(),
            path: format!("/{raw}"),
            authorization: None,
        })
    }

    pub(crate) fn authorize(&mut self, token: &str) -> Result<()> {
        if !matches!(self.route, Route::Remote(_))
            || self.authorization.is_some()
            || !super::valid_credential(token)
        {
            return Err("仅可为已确认的 HTTPS 服务设置一次 Bearer 凭据。".into());
        }
        let value = zeroize::Zeroizing::new(format!("Bearer {token}"));
        let mut header = HeaderValue::from_str(&value).map_err(|_| INVALID)?;
        header.set_sensitive(true);
        self.authorization = Some(header);
        Ok(())
    }
    pub(crate) fn execute(self, op: Operation, stop: &AtomicBool) -> Result<String> {
        if matches!(op, Operation::AcpPrompt { .. }) {
            return Err(BAD.into());
        }
        let mut link = Link {
            dest: self,
            stop,
            until: Instant::now() + Duration::from_secs(180),
            version: None,
            session: None,
            reply: None,
            remaining: BUDGET,
            messages: 256,
        };
        let result = super::run(op, &mut link);
        if link.session.is_some() && link.version.is_some() && link.check().is_ok() {
            // No further content is sent. Dropping the in-memory ID is final
            // even for servers which do not support terminating a session.
            link.until = link.until.min(Instant::now() + Duration::from_secs(2));
            let _ = transport::run(|| link.check(), link.post(None));
        }
        let content = result?;
        if content.len() > BUDGET {
            return Err(LIMIT.into());
        }
        Ok(content)
    }
}

struct Link<'a> {
    dest: Destination,
    stop: &'a AtomicBool,
    until: Instant,
    version: Option<String>,
    session: Option<HeaderValue>,
    reply: Option<Value>,
    remaining: usize,
    messages: usize,
}
impl Link<'_> {
    fn check(&self) -> Result<()> {
        if self.stop.load(Ordering::Acquire) || Instant::now() >= self.until {
            Err(CLOSED.into())
        } else {
            Ok(())
        }
    }
    async fn post(&self, frame: Option<&Value>) -> Result<Response<Incoming>> {
        self.check()?;
        let (method, data) = if let Some(value) = frame {
            ("POST", serde_json::to_vec(value).map_err(|_| BAD)?)
        } else {
            ("DELETE", vec![])
        };
        if data.len() > BUDGET {
            return Err(LIMIT.into());
        }
        let mut req = Request::builder()
            .method(method)
            .uri(&self.dest.path)
            .header(HOST, &self.dest.authority)
            .header(ACCEPT, "application/json, text/event-stream")
            .header(CONNECTION, "close");
        if let Some(id) = &self.session {
            req = req.header(SESSION, id)
        }
        if let Some(header) = &self.dest.authorization {
            req = req.header(AUTHORIZATION, header)
        }
        if let Some(version) = &self.version {
            req = req.header("mcp-protocol-version", version)
        }
        if frame.is_some() {
            req = req.header(CONTENT_TYPE, "application/json")
        }
        let req = req
            .body(Full::new(Bytes::from(data)))
            .map_err(|_| INVALID)?;
        let res = match &self.dest.route {
            Route::Local(addr) => {
                transport::exchange(
                    TcpStream::connect(addr)
                        .await
                        .map_err(|_| "无法连接本机 MCP 服务")?,
                    req,
                    || self.check(),
                )
                .await
            }
            Route::Remote(target) => {
                transport::exchange(target.connect().await?, req, || self.check()).await
            }
        }?;
        Ok(res)
    }
    fn bind_session(&mut self, response: &Response<Incoming>, init: bool) -> Result<()> {
        let mut values = response.headers().get_all(SESSION).iter();
        if let Some(value) = values.next() {
            if values.next().is_some()
                || value.is_empty()
                || value.len() > 1024
                || !value.as_bytes().iter().all(u8::is_ascii_graphic)
            {
                return Err(BAD.into());
            }
            if init && self.session.is_none() {
                let mut id = value.clone();
                id.set_sensitive(true);
                self.session = Some(id);
            } else if self.session.as_ref() != Some(value) {
                return Err(BAD.into());
            }
        }
        Ok(())
    }
    async fn accepted(&mut self, res: Response<Incoming>) -> Result<()> {
        self.bind_session(&res, false)?;
        if res.status() != StatusCode::ACCEPTED
            || Limited::new(res.into_body(), 0).collect().await.is_err()
        {
            return Err(BAD.into());
        }
        Ok(())
    }
    async fn transact(&mut self, frame: &Value) -> Result<()> {
        let res = self.post(Some(frame)).await?;
        if frame.get("id").is_none() {
            return self.accepted(res).await;
        }
        match res.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err("服务要求授权或拒绝本次访问。当前连接仅支持匿名请求。".into());
            }
            _ => return Err(LOST.into()),
        }
        self.bind_session(&res, frame["method"] == "initialize")?;
        let mut types = res.headers().get_all(CONTENT_TYPE).iter();
        let mime = types
            .next()
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            .map(str::trim)
            .ok_or(BAD)?;
        if types.next().is_some() {
            return Err(BAD.into());
        }
        let reply = if mime.eq_ignore_ascii_case("application/json") {
            let bytes = Limited::new(res.into_body(), self.remaining)
                .collect()
                .await
                .map_err(|_| LOST)?
                .to_bytes();
            self.remaining -= bytes.len();
            serde_json::from_slice(&bytes).map_err(|_| BAD)?
        } else if mime.eq_ignore_ascii_case("text/event-stream") {
            self.stream(res.into_body()).await?
        } else {
            return Err(BAD.into());
        };
        if reply.get("method").is_some() || reply.get("id") != frame.get("id") {
            return Err(BAD.into());
        }
        self.reply = Some(reply);
        Ok(())
    }
    async fn stream(&mut self, mut body: Incoming) -> Result<Value> {
        let mut decoder = Events::default();
        while let Some(chunk) = body.frame().await {
            self.check()?;
            let Ok(bytes) = chunk.map_err(|_| LOST)?.into_data() else {
                continue;
            };
            self.remaining = self.remaining.checked_sub(bytes.len()).ok_or(LIMIT)?;
            for b in bytes {
                let Some(frame) = decoder.push(b)? else {
                    continue;
                };
                self.messages = self.messages.checked_sub(1).ok_or(LIMIT)?;
                if frame["jsonrpc"] != "2.0" {
                    return Err(BAD.into());
                }
                let Some(op) = frame.get("method") else {
                    return Ok(frame);
                };
                if frame.get("result").is_some() || frame.get("error").is_some() {
                    return Err(BAD.into());
                }
                let op = op.as_str().ok_or(BAD)?;
                if let Some(token) = frame.get("id") {
                    // Only answer protocol control messages. The shared client
                    // cannot start other tools or grant permission in response.
                    let response = super::control_reply(op, token)?;
                    let ack = self.post(Some(&response)).await?;
                    self.accepted(ack).await?;
                }
            }
        }
        Err(LOST.into())
    }
}
impl Transport for Link<'_> {
    fn negotiated(&mut self, version: &str) -> Result<()> {
        if version == "2024-11-05" {
            return Err("此服务仅支持旧版 SSE，请使用 Streamable HTTP 服务。".into());
        }
        self.version = Some(version.to_owned());
        Ok(())
    }
    fn send(&mut self, frame: &Value) -> Result<()> {
        if self.reply.is_some() {
            return Err(BAD.into());
        }
        self.messages = self.messages.checked_sub(1).ok_or(LIMIT)?;
        let stop = self.stop;
        let until = self.until;
        transport::run(
            || {
                if stop.load(Ordering::Acquire) || Instant::now() >= until {
                    Err(CLOSED.into())
                } else {
                    Ok(())
                }
            },
            self.transact(frame),
        )
    }
    fn receive(&mut self) -> Result<Value> {
        self.check()?;
        self.reply.take().ok_or_else(|| LOST.into())
    }
}

#[derive(Default)]
struct Events {
    line: Vec<u8>,
    data: Vec<u8>,
    cr: bool,
}
impl Events {
    fn push(&mut self, b: u8) -> Result<Option<Value>> {
        if std::mem::take(&mut self.cr) && b == b'\n' {
            return Ok(None);
        }
        if b != b'\n' && b != b'\r' {
            self.line.push(b);
            return Ok(None);
        }
        self.cr = b == b'\r';
        let line = std::str::from_utf8(&self.line).map_err(|_| BAD)?;
        if line.is_empty() {
            let data = std::mem::take(&mut self.data);
            if data.iter().all(u8::is_ascii_whitespace) {
                return Ok(None);
            }
            return serde_json::from_slice(&data)
                .map(Some)
                .map_err(|_| BAD.into());
        }
        if let Some(value) = line.strip_prefix("data:") {
            self.data
                .extend_from_slice(value.strip_prefix(' ').unwrap_or(value).as_bytes());
            self.data.push(b'\n')
        }
        self.line.clear();
        Ok(None)
    }
}

#[cfg(test)]
mod tests;
