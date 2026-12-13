//! Single-segment POST. The authenticated socket never supplies an arbitrary
//! HTTP request. Only the bearer, recipient, model and agreed WAV are used.
use super::*;
use crate::transport::{self, TlsTarget};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, body::Bytes, header::HeaderValue};
use std::sync::atomic::AtomicU8;
use zeroize::Zeroizing;

const BAD_REPLY: &str = "external_bad_response";
const UNREACHABLE: &str = "external_unreachable";
const INVALID: &str = "external_invalid_settings";

pub(super) struct Target {
    pub(super) style: &'static str,
    pub(super) base: String,
    pub(super) url: String,
    pub(super) model: String,
    key: Zeroizing<String>,
    pub(super) tls: TlsTarget,
    host: String,
    path: String,
}
impl Target {
    pub(super) fn parse(config: &Value) -> Api<Self> {
        if !config.as_object().is_some_and(|m| {
            m.keys()
                .all(|s| matches!(s.as_str(), "style" | "baseUrl" | "model" | "apiKey"))
        }) {
            return Err(INVALID);
        }
        let base = config["baseUrl"].as_str().ok_or(INVALID)?;
        let (tls, host, path) = transport::https_destination(base).ok_or(INVALID)?;
        if host.len() > 120
            || path.len() > 180
            || host != host.to_ascii_lowercase()
            || crate::library::policy::sensitive(&base.to_lowercase())
        {
            return Err(INVALID);
        }
        let (style, path, model) = match config["style"].as_str() {
            Some("deepseek")
                if matches!(path, "" | "v1" | "v1/tools/asr") && config.get("model").is_none() =>
            {
                ("deepseek", "/v1/tools/asr".into(), "DeepSeek ASR")
            }
            Some("openai") => {
                let name = config["model"]
                    .as_str()
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= 100
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"-._:/".contains(&b))
                            && !crate::library::policy::sensitive(&s.to_ascii_lowercase())
                    })
                    .ok_or(INVALID)?;
                let prefix = format!("/{path}");
                let path = if prefix.ends_with("/audio/transcriptions") {
                    prefix
                } else {
                    format!("{}/audio/transcriptions", prefix.trim_end_matches('/'))
                };
                ("openai", path, name)
            }
            _ => return Err(INVALID),
        };
        let key = config["apiKey"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 4096 && s.bytes().all(|b| b.is_ascii_graphic()))
            .ok_or("external_key_required_for_endpoint")?;
        if key.len() >= 8 && (base.contains(key) || model.contains(key)) {
            return Err(INVALID);
        }
        Ok(Self {
            style,
            base: base.into(),
            url: format!("https://{host}{path}"),
            model: model.into(),
            key: Zeroizing::new(key.into()),
            tls,
            host: host.into(),
            path,
        })
    }
    fn multipart(&self, wav: &[u8], lang: Option<&str>) -> Api<Request<Full<Bytes>>> {
        let boundary = format!("cmspark-{}", Uuid::new_v4().simple());
        let mut bytes=format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n").into_bytes();
        bytes.extend_from_slice(wav);
        if self.style == "openai" {
            for (name, value) in [
                ("model", Some(self.model.as_str())),
                ("language", lang),
                ("response_format", Some("json")),
            ] {
                if let Some(value) = value {
                    bytes.extend_from_slice(format!("\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}").as_bytes())
                }
            }
        }
        bytes.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let bearer = Zeroizing::new(format!("Bearer {}", self.key.as_str()));
        let mut auth = HeaderValue::from_str(&bearer).map_err(|_| INVALID)?;
        auth.set_sensitive(true);
        Request::post(&self.path)
            .header("Host", &self.host)
            .header("Connection", "close")
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .header("Authorization", auth)
            .body(Full::new(Bytes::from(bytes)))
            .map_err(|_| INVALID)
    }
    pub(super) fn send(&self, wav: &[u8], language: Option<&str>, gate: &Gate) -> Api<String> {
        let request = self.multipart(wav, language)?;
        let started = Instant::now();
        let check = || {
            if gate.stop.load(Ordering::Acquire) {
                Err("aborted".into())
            } else if started.elapsed() >= Duration::from_secs(TIMEOUT) {
                Err("external_timeout".into())
            } else {
                Ok(())
            }
        };
        let result = transport::run(check, async {
            let socket = self.tls.connect().await?;
            let response = transport::exchange(socket, request, || {
                check()?;
                gate.stage
                    .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                    .map(|_| ())
                    .map_err(|_| "aborted".to_owned())
            })
            .await?;
            gate.stage.store(2, Ordering::Release);
            let code = match response.status().as_u16() {
                200..=299 => None,
                300..=399 => Some("external_redirect"),
                401 | 403 => Some("external_unauthorized"),
                404 => Some("external_endpoint"),
                408 | 504 => Some("external_timeout"),
                413 => Some("external_too_large"),
                429 => Some("external_rate_limited"),
                500..=599 => Some("external_unavailable"),
                _ => Some(BAD_REPLY),
            };
            if let Some(code) = code {
                return Ok(Err(code));
            }
            let bytes = match Limited::new(response.into_body(), 128 * 1024)
                .collect()
                .await
            {
                Ok(body) => body.to_bytes(),
                Err(_) => return Ok(Err(BAD_REPLY)),
            };
            let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
                return Ok(Err(BAD_REPLY));
            };
            let Some(text) = value["text"]
                .as_str()
                .filter(|t| t.len() <= 32 * 1024 && !t.contains(self.key.as_str()))
                .and_then(|t| assistant::clean(t, 8192).ok())
            else {
                return Ok(Err(BAD_REPLY));
            };
            let text = text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            Ok(Ok(text))
        });
        result.map_err(|code| match code.as_str() {
            "external_timeout" => "external_timeout",
            "aborted" => "aborted",
            _ => UNREACHABLE,
        })?
    }
}

#[derive(Default)]
pub(super) struct Gate {
    stop: AtomicBool,
    // 0 waiting, 1 potentially sent, 2 received headers, 3 cancelled before dispatch.
    stage: AtomicU8,
}
impl Gate {
    pub(super) fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        let _ = self
            .stage
            .compare_exchange(0, 3, Ordering::AcqRel, Ordering::Acquire);
    }
    pub(super) fn delivery(&self) -> &'static str {
        match self.stage.load(Ordering::Acquire) {
            1 => "unknown",
            2 => "sent",
            _ => "not_sent",
        }
    }
}
