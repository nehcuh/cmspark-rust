//! A credential and its approved destination form one immutable in-memory value.
//! Stored strings can construct only a loopback connection through the legacy API.
use super::{Cancellation, address};
use crate::transport::{TlsTarget, exchange, https_destination};
use http_body_util::Full;
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{ACCEPT, AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST, HeaderName, HeaderValue},
};
use std::{
    net::SocketAddr,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};
use tokio::{net::TcpStream, time::timeout};
use zeroize::Zeroizing;

#[cfg(feature = "native-runtime")]
mod effort;
#[cfg(feature = "native-runtime")]
pub(crate) use effort::Effort;

const BAD_ENDPOINT: &str = "远程服务需要 HTTPS 域名和接口前缀，不能包含账号、参数或密钥";
const BAD_KEY: &str = "请填写有效的 API Key";
pub(super) const CONNECT: &str = "无法连接模型服务，请检查地址、网络和端口";
pub(super) const LOCAL_CONNECT: &str = "连接失败，请确认本机模型服务已启动且端口正确";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Provider {
    #[default]
    Local,
    OpenAi,
    Responses,
    Anthropic,
    Gemini,
}

impl Provider {
    pub const ALL: [Self; 5] = [
        Self::Local,
        Self::OpenAi,
        Self::Responses,
        Self::Anthropic,
        Self::Gemini,
    ];

    // Shared wire identifiers for the encrypted desktop book and paired panel.
    pub(crate) fn protocol(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::OpenAi => "openai",
            Self::Responses => "responses",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
        }
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) fn from_protocol(protocol: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.protocol() == protocol)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "本机",
            Self::OpenAi => "OpenAI 兼容",
            Self::Responses => "Responses",
            Self::Anthropic => "Anthropic",
            Self::Gemini => "Gemini",
        }
    }

    pub fn default_base(self) -> &'static str {
        match self {
            Self::Local => "http://127.0.0.1:8000/v1",
            Self::OpenAi | Self::Responses => "https://api.openai.com/v1",
            Self::Anthropic => "https://api.anthropic.com/v1",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta",
        }
    }
}

pub fn validate_endpoint(provider: Provider, base: &str) -> Result<(), String> {
    if provider == Provider::Local {
        super::validate_base(base)
    } else {
        Remote::parse(provider, base).map(|_| ())
    }
}

#[derive(Clone)]
struct Remote {
    target: TlsTarget,
    proxy_compat: bool,
    authority: String,
    prefix: String,
}

impl Remote {
    fn parse(provider: Provider, base: &str) -> Result<Self, String> {
        if provider == Provider::Local || base.len() > 2048 {
            return Err(BAD_ENDPOINT.into());
        }
        let (target, authority, path) = https_destination(base).ok_or(BAD_ENDPOINT)?;
        let mut prefix = if path.is_empty() {
            String::new()
        } else {
            format!("/{path}")
        };
        match provider {
            Provider::Anthropic => {
                if let Some(base) = prefix.strip_suffix("/messages") {
                    prefix = base.to_owned();
                } else if !prefix.to_ascii_lowercase().ends_with("/v1") {
                    prefix.push_str("/v1");
                }
            }
            Provider::Gemini if prefix.is_empty() => prefix.push_str("/v1beta"),
            Provider::OpenAi | Provider::Responses if prefix.is_empty() => prefix.push_str("/v1"),
            _ => {}
        }
        Ok(Self {
            target,
            proxy_compat: false,
            authority: authority.to_owned(),
            prefix,
        })
    }
}

#[derive(Clone)]
enum Route {
    Local(SocketAddr),
    Remote(Remote),
}

#[derive(Clone)]
pub struct Endpoint {
    #[cfg(test)]
    pub(crate) live_probe: Option<crate::tests::remote_live::Probe>,
    provider: Provider,
    base: String,
    key: Arc<Zeroizing<String>>,
    revoked: Arc<AtomicBool>,
    route: Route,
    chat_output_limit: u64,
    #[cfg(feature = "native-runtime")]
    effort: Option<effort::Choice>,
}

impl Endpoint {
    pub fn local(base: &str, key: &str) -> Result<Self, String> {
        let addr = address(base)?;
        Self::new(Provider::Local, base, key, Route::Local(addr))
    }

    /// Call only after an explicit approval of this provider, address and key.
    /// This value deliberately has no Deserialize, Default, Debug or setters.
    pub fn confirm_remote(provider: Provider, base: &str, key: &str) -> Result<Self, String> {
        let remote = Remote::parse(provider, base)?;
        Self::new(provider, base, key, Route::Remote(remote))
    }

    #[cfg(test)]
    pub(crate) fn confirm_remote_with_fixture_for_test(
        provider: Provider,
        base: &str,
        key: &str,
        peer: crate::transport::fixture::Peer,
    ) -> Self {
        let mut ep = Self::confirm_remote(provider, base, key).unwrap();
        let Route::Remote(remote) = &mut ep.route else {
            unreachable!()
        };
        remote.target.fixture = Some(peer);
        ep
    }

    fn new(provider: Provider, base: &str, key: &str, route: Route) -> Result<Self, String> {
        if key.len() > 4096
            || !key.bytes().all(|b| b.is_ascii_graphic())
            || (provider != Provider::Local && key.is_empty())
        {
            return Err(BAD_KEY.into());
        }
        Ok(Self {
            #[cfg(test)]
            live_probe: None,
            provider,
            base: base.to_owned(),
            key: Arc::new(Zeroizing::new(key.to_owned())),
            revoked: Arc::default(),
            route,
            chat_output_limit: 0,
            #[cfg(feature = "native-runtime")]
            effort: None,
        })
    }

    /// Attach the per-request chat ceiling only to the copy used for this turn.
    /// Probes, catalog extraction and background jobs keep their own budgets.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn for_chat(mut self, limit: u64) -> Self {
        self.chat_output_limit = limit.min(super::CHAT_OUTPUT_LIMIT_MAX);
        self
    }

    pub(super) fn apply_chat_limit(&self, payload: &mut serde_json::Value) {
        let limit = self.chat_output_limit;
        if limit == 0 {
            return;
        }
        match self.provider {
            Provider::Responses => payload["max_output_tokens"] = limit.into(),
            Provider::Gemini => payload["generationConfig"]["maxOutputTokens"] = limit.into(),
            Provider::OpenAi if self.base.starts_with("https://api.openai.com/") => {
                payload["max_completion_tokens"] = limit.into()
            }
            Provider::Local | Provider::OpenAi | Provider::Anthropic => {
                payload["max_tokens"] = limit.into()
            }
        }
    }

    /// Also cancels unfinished requests made by clones of this approval.
    /// Already delivered bytes cannot be recalled.
    pub fn revoke(&self) {
        self.revoked
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn mentions_credential(&self, text: &str) -> bool {
        !self.key.is_empty() && text.contains(self.key.as_str())
    }

    pub(crate) fn model_proxy_compat(&self) -> bool {
        matches!(&self.route, Route::Remote(r) if r.proxy_compat)
    }

    pub(crate) fn with_model_proxy_compat(mut self, enabled: bool) -> Self {
        if let Route::Remote(r) = &mut self.route {
            r.proxy_compat = enabled;
        }
        self
    }

    pub(crate) fn same_connection(&self, other: &Self) -> bool {
        self.provider == other.provider
            && self.base == other.base
            && self.key.as_str() == other.key.as_str()
            && self.model_proxy_compat() == other.model_proxy_compat()
            && !self.is_revoked()
    }

    pub(crate) fn is_revoked(&self) -> bool {
        self.revoked.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(super) fn cancellation<'a>(&'a self, request: &'a AtomicBool) -> Cancellation<'a> {
        Cancellation {
            request,
            revoked: &self.revoked,
        }
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }
    pub fn base(&self) -> &str {
        &self.base
    }

    pub(super) fn google_usage(&self) -> bool {
        self.provider == Provider::Gemini
            && matches!(&self.route, Route::Remote(r)
            if r.authority.strip_suffix(":443").unwrap_or(&r.authority)
                .eq_ignore_ascii_case("generativelanguage.googleapis.com")
            && matches!(r.prefix.as_str(), "/v1" | "/v1beta"))
    }

    fn build_request(
        &self,
        post: Option<(&str, Vec<u8>)>,
        streaming: bool,
    ) -> Result<Request<Full<Bytes>>, String> {
        let (authority, prefix) = match &self.route {
            Route::Local(addr) => (addr.to_string(), "/v1"),
            Route::Remote(r) => (r.authority.clone(), r.prefix.as_str()),
        };
        let mut request = Request::builder()
            .header(HOST, authority)
            .header(CONNECTION, "close");
        if !self.key.is_empty() {
            let (name, value) = match self.provider {
                Provider::Anthropic => {
                    request = request.header("anthropic-version", "2023-06-01");
                    (
                        HeaderName::from_static("x-api-key"),
                        HeaderValue::from_str(&self.key),
                    )
                }
                Provider::Gemini => (
                    HeaderName::from_static("x-goog-api-key"),
                    HeaderValue::from_str(&self.key),
                ),
                _ => (
                    AUTHORIZATION,
                    HeaderValue::from_str(&Zeroizing::new(format!("Bearer {}", self.key.as_str()))),
                ),
            };
            let mut value = value.map_err(|_| BAD_KEY)?;
            value.set_sensitive(true);
            request = request.header(name, value);
        }
        let request = match post {
            Some((model, bytes)) => {
                #[cfg(test)]
                if let Some(probe) = &self.live_probe {
                    probe.request(&bytes);
                }
                let path = match self.provider {
                    Provider::Local | Provider::OpenAi => format!("{prefix}/chat/completions"),
                    Provider::Responses => format!("{prefix}/responses"),
                    Provider::Anthropic => format!("{prefix}/messages"),
                    Provider::Gemini => {
                        let id = super::protocol::gemini_id(model)?;
                        if streaming {
                            format!("{prefix}/models/{id}:streamGenerateContent?alt=sse")
                        } else {
                            format!("{prefix}/models/{id}:generateContent")
                        }
                    }
                };
                request
                    .method("POST")
                    .uri(path)
                    .header(CONTENT_TYPE, "application/json")
                    .header(
                        ACCEPT,
                        if streaming {
                            "text/event-stream, application/json"
                        } else {
                            "application/json"
                        },
                    )
                    .body(Full::new(Bytes::from(bytes)))
            }
            None => {
                let path = match self.provider {
                    Provider::Gemini => format!("{prefix}/models?pageSize=1000"),
                    Provider::Anthropic => format!("{prefix}/models?limit=1000"),
                    _ => format!("{prefix}/models"),
                };
                request
                    .uri(path)
                    .header(ACCEPT, "application/json")
                    .body(Full::new(Bytes::new()))
            }
        };
        request.map_err(|_| "无法创建模型服务请求".into())
    }

    pub(super) async fn request(
        &self,
        post: Option<(&str, Vec<u8>)>,
        cancel: Cancellation<'_>,
    ) -> Result<Response<Incoming>, String> {
        self.request_mode(post, cancel, true).await
    }

    // Tool proposals need a complete response before any callback is eligible.
    // Both modes share the same approved endpoint, credentials and HTTP policy.
    pub(super) async fn request_mode(
        &self,
        post: Option<(&str, Vec<u8>)>,
        cancel: Cancellation<'_>,
        streaming: bool,
    ) -> Result<Response<Incoming>, String> {
        cancel.check()?;
        let request = self.build_request(post, streaming)?;
        let response = match &self.route {
            Route::Local(addr) => {
                let socket = timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
                    .await
                    .map_err(|_| CONNECT)?
                    .map_err(|_| LOCAL_CONNECT)?;
                exchange(socket, request, || cancel.check()).await?
            }
            Route::Remote(remote) => {
                let socket = timeout(
                    CONNECT_TIMEOUT,
                    remote.target.connect_approved_model(remote.proxy_compat),
                )
                .await
                .map_err(|_| CONNECT)?
                .map_err(|e| match e {
                    crate::transport::ConnectError::NonPublic if !remote.proxy_compat =>
                        "模型地址未解析到公网。若使用可信代理的 198.18/15 合成地址，可在模型设置中开启代理兼容。".to_owned(),
                    _ => String::from(e),
                })?;
                exchange(socket, request, || cancel.check()).await?
            }
        };
        // No redirects, retries, proxy lookup or reflection of remote error bodies.
        match response.status() {
            StatusCode::OK => Ok(response),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err("请检查模型服务的 API Key 和访问权限".into())
            }
            StatusCode::NOT_FOUND => Err("找不到接口或模型，请检查服务地址和模型名称".into()),
            StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT => {
                Err(super::TIMED_OUT.into())
            }
            StatusCode::TOO_MANY_REQUESTS => Err("模型服务限流，请稍后重试或检查配额".into()),
            status if status.is_redirection() => Err("为保护对话隐私，已拒绝服务重定向".into()),
            status => Err(format!("模型服务请求失败（HTTP {}）", status.as_u16())),
        }
    }
}

#[test]
fn http_timeouts_are_distinct_from_permissions_and_rate_limits() {
    use std::io::Write;

    let auth = "请检查模型服务的 API Key 和访问权限";
    for (code, expected) in [
        (408, super::TIMED_OUT),
        (504, super::TIMED_OUT),
        (401, auth),
        (403, auth),
        (429, "模型服务限流，请稍后重试或检查配额"),
        (503, "模型服务请求失败（HTTP 503）"),
    ] {
        let (base, server) = super::tests::serve(move |socket, _, _| {
            write!(socket, "HTTP/1.1 {code} Error\r\n\r\nprivate-body").unwrap();
        });
        let error = super::models(&base).unwrap_err();
        server.join().unwrap();
        assert_eq!(error, expected, "HTTP {code}");
    }
}

#[cfg(test)]
mod tests;
