//! Anonymous, single-document requests. No profile, DOM automation, scripts,
//! subresources, redirects, cookies, auth headers or caller-supplied URLs.
use crate::{
    inference,
    transport::{self, TlsTarget},
};
use http_body_util::{BodyExt, Limited};
use hyper::header::{CONTENT_ENCODING, CONTENT_TYPE};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const ENGINE: &str = "html.duckduckgo.com";
const LIMIT: usize = 1024 * 1024;
const FAILED: &str = "公开网页暂时无法读取";

pub(crate) struct Page {
    host: String,
    path: String,
}

impl Page {
    pub(super) fn search(query: &str) -> Self {
        let args = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", query)
            .finish();
        Self {
            host: ENGINE.into(),
            path: format!("/html/?{args}"),
        }
    }

    // Only the response parser below can mint a source. The model receives
    // opaque turn-local indices and cannot specify a URL or change a path.
    fn from_result(raw: &str) -> Option<Self> {
        let (_, host, _) = transport::https_destination(raw)?;
        if host.contains(':')
            || host.split('.').any(|part| part.starts_with("xn--"))
            || matches!(
                host.rsplit('.').next()?,
                "internal" | "test" | "onion" | "invalid" | "home" | "lan" | "arpa" | "example"
            )
            || !host
                .rsplit('.')
                .next()?
                .bytes()
                .all(|b| b.is_ascii_alphabetic())
            || host.ends_with(".duckduckgo.com")
            || host == "duckduckgo.com"
        {
            return None;
        }
        let url = url::Url::parse(raw).ok()?;
        if url.domain()? != host
            || url.path().starts_with("//")
            || url.query().is_some()
            || url.fragment().is_some()
            || url.password().is_some()
            || !url.username().is_empty()
        {
            return None;
        }
        Some(Self {
            host: host.to_owned(),
            path: url.path().to_owned(),
        })
    }

    pub(crate) fn host(&self) -> &str {
        &self.host
    }
    pub(super) fn search_page(&self) -> bool {
        self.host == ENGINE
    }
    pub(crate) fn path(&self) -> &str {
        &self.path
    }
    pub(super) fn url(&self) -> String {
        format!("https://{}{}", self.host, self.path)
    }

    pub(super) fn candidates(html: &str) -> impl Iterator<Item = (String, Self)> {
        super::html::results(html)
            .into_iter()
            .filter_map(|(title, address)| Some((title, Self::from_result(&address)?)))
    }

    pub(super) fn fetch(
        &self,
        cancel: &AtomicBool,
        endpoint: &inference::Endpoint,
    ) -> Result<String, String> {
        let target = TlsTarget::new(self.host.clone(), 443);
        self.download(target, cancel, endpoint)
    }

    fn download(
        &self,
        target: TlsTarget,
        cancel: &AtomicBool,
        endpoint: &inference::Endpoint,
    ) -> Result<String, String> {
        let check = || {
            if cancel.load(Ordering::Acquire) || endpoint.is_revoked() {
                Err(inference::CANCELLED.into())
            } else {
                Ok(())
            }
        };
        // The model tool loop already owns a current-thread runtime. A scoped
        // helper keeps network timeouts and cancellation independent of it.
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    transport::run(check, async {
                        tokio::time::timeout(Duration::from_secs(12), async {
                            let response = target.research_get(self, check).await?;
                            if response.status() != hyper::StatusCode::OK
                                || response.headers().contains_key(CONTENT_ENCODING)
                            {
                                return Err(FAILED.into());
                            }
                            let kind = response
                                .headers()
                                .get(CONTENT_TYPE)
                                .and_then(|h| h.to_str().ok())
                                .ok_or(FAILED)?
                                .to_ascii_lowercase();
                            if !kind
                                .split(';')
                                .next()
                                .is_some_and(|t| t.trim() == "text/html")
                                || kind.contains("charset=")
                                    && !kind.contains("utf-8")
                                    && !kind.contains("utf8")
                            {
                                return Err("来源没有提供可读取的 UTF-8 网页".into());
                            }
                            let bytes = Limited::new(response.into_body(), LIMIT)
                                .collect()
                                .await
                                .map_err(|_| FAILED)?
                                .to_bytes();
                            check()?;
                            String::from_utf8(bytes.into()).map_err(|_| FAILED.to_owned())
                        })
                        .await
                        .map_err(|_| "读取公开网页超时")?
                    })
                })
                .join()
                .map_err(|_| FAILED.to_owned())?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_get_is_anonymous_and_does_not_follow_redirects() {
        use std::io::{BufRead, BufReader, Write};
        let endpoint =
            inference::Endpoint::local("http://127.0.0.1:8000/v1", "test-private-key").unwrap();
        let cancel = AtomicBool::new(false);
        for (status, content_type) in [
            ("302 Found", "text/html"),
            ("200 OK", "application/json"),
            ("200 OK", "text/html; charset=utf-8"),
        ] {
            let page = Page::from_result("https://example.org/news/").unwrap();
            let (peer, server) = transport::fixture::tls("example.org", move |mut socket| {
                let mut input = BufReader::new(&mut socket);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    assert_ne!(input.read_line(&mut headers).unwrap(), 0);
                }
                let headers = headers.to_ascii_lowercase();
                assert!(
                    headers.starts_with("get /news/ http/1.1\r\n")
                        && headers.contains("host: example.org\r\n")
                );
                for secret in [
                    "test-private-key",
                    "authorization:",
                    "cookie:",
                    "referer:",
                    "proxy-authorization:",
                ] {
                    assert!(!headers.contains(secret));
                }
                write!(socket,"HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nLocation: https://another.example.com/\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello").unwrap();
                socket.flush().unwrap();
            });
            let mut target = TlsTarget::new("example.org".to_owned(), 443);
            target.fixture = Some(peer);
            let result = page.download(target, &cancel, &endpoint);
            server.join().unwrap();
            if status == "200 OK" && content_type.starts_with("text/html") {
                assert_eq!(result.unwrap(), "hello");
            } else if status == "200 OK" {
                assert_eq!(result.unwrap_err(), "来源没有提供可读取的 UTF-8 网页");
            } else {
                assert_eq!(result.unwrap_err(), FAILED);
            }
        }
    }

    #[test]
    fn rejects_untrusted_targets_and_preserves_trailing_slash() {
        assert_eq!(
            Page::from_result("https://example.org/post/")
                .unwrap()
                .path(),
            "/post/"
        );
        for url in [
            "http://example.org/post",
            "https://127.0.0.1/",
            "https://example.org@site.com/",
            "https://test.internal/x",
            "https://secret.local/a",
            "https://example.org:8000/",
            "https://example.org/a?token=x",
            "https://example.org/../a",
            "https://example.org/%2fabc",
            "https://example.org//a",
            "https://example.org/a#foo",
            "https://localhost/",
        ] {
            assert!(Page::from_result(url).is_none(), "{url}");
        }
        assert_eq!(
            Page::search("A&B 中文").path(),
            "/html/?q=A%26B+%E4%B8%AD%E6%96%87"
        );
    }

    #[test]
    #[ignore = "explicit public web smoke test using a synthetic programming language query"]
    fn live_public_search_and_source_read() {
        let cancel = AtomicBool::new(false);
        let endpoint = inference::Endpoint::local("http://127.0.0.1:1234/v1", "").unwrap();
        let body = Page::search("rust programming language")
            .fetch(&cancel, &endpoint)
            .unwrap();
        let (_, source) = Page::candidates(&body)
            .find(|(_, p)| p.host() == "rust-lang.org" && p.path() == "/")
            .expect("official Rust project homepage in results");
        let body = source.fetch(&cancel, &endpoint).unwrap();
        let (title, text) = super::super::html::article(&body).unwrap();
        assert!(title.contains("Rust") && text.len() > 100);
    }
}
