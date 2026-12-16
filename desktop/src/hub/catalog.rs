//! The bundled document and the optional official update share one schema.
//! Updates carry prose and ordering. New credential destinations require a release.
use super::{Entry, skills};
use crate::{
    Result,
    execution::profile::{Profile, Target},
    transport::{self, TlsTarget},
    updates::REPOSITORY,
};
use http_body_util::{BodyExt, Limited};
use hyper::{
    StatusCode,
    body::Bytes,
    header::{CONTENT_ENCODING, CONTENT_TYPE},
};
use serde::Deserialize;
use serde_json::{json, value::RawValue};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::time::timeout;

const HOSTNAME: &str = "raw.githubusercontent.com";
const BUNDLED: &[u8] = include_bytes!("../../assets/catalog/v1.json");
const LIMIT: usize = 96 * 1024;
const INVALID: &str = "推荐目录格式或内容未通过校验，已保留原列表。";

pub(super) fn bundled() -> Vec<Entry> {
    parse(BUNDLED, "内置推荐").unwrap_or_default()
}

// Only the explicit refresh action reaches this path. Never resolve or contact
// an MCP destination when listing, inspecting or validating catalog entries.
pub(super) fn online(cancel: &AtomicBool) -> Result<Vec<Entry>> {
    fetch(TlsTarget::new(HOSTNAME.to_owned(), 443), cancel)
}

fn fetch(target: TlsTarget, cancel: &AtomicBool) -> Result<Vec<Entry>> {
    let path = format!("/{REPOSITORY}/main/desktop/assets/catalog/v1.json");
    let bytes = download(target, &path, LIMIT, true, cancel)?;
    parse(&bytes, "在线推荐")
}

// Shared anonymous, size-limited, non-redirecting GET. Only the bundled-repository
// catalog path needs GitHub's plain-text content type.
pub(super) fn download(
    target: TlsTarget,
    path: &str,
    limit: usize,
    plain: bool,
    cancel: &AtomicBool,
) -> Result<Bytes> {
    let active = || {
        if cancel.load(Ordering::Acquire) {
            return Err("已取消读取目录。".to_owned());
        }
        Ok(())
    };
    transport::run(active, async {
        timeout(Duration::from_secs(12), async {
            let response = target.catalog_get(path, plain, active).await?;
            if response.status() != StatusCode::OK {
                return Err(match response.status() {
                    StatusCode::TOO_MANY_REQUESTS | StatusCode::FORBIDDEN => {
                        "目录限流或拒绝访问，请稍后重试或更换来源。".into()
                    }
                    _ => format!(
                        "无法读取目录（HTTP {}），请核对来源。",
                        response.status().as_u16()
                    ),
                });
            }
            let mime = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                .map(str::trim);
            if !(mime == Some("application/json") || plain && mime == Some("text/plain"))
                || response.headers().contains_key(CONTENT_ENCODING)
            {
                return Err("目录响应类型不受支持。".into());
            }
            let data = Limited::new(response.into_body(), limit)
                .collect()
                .await
                .map_err(|_| "目录过大或响应不完整。")?
                .to_bytes();
            Ok(data)
        })
        .await
        .map_err(|_| "访问目录超时，请稍后再试。")?
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog<'a> {
    version: u8,
    #[serde(borrow)]
    mcp: Vec<&'a RawValue>,
    #[serde(borrow)]
    skills: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Service {
    name: String,
    description: String,
    url: String,
    auth: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Skill {
    name: String,
    description: String,
    steps: Vec<String>,
}

// Serde also deserializes a struct from a positional array. Require the named
// fields and let the derived visitors reject duplicate and unknown fields.
fn object<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T> {
    if !text.trim_ascii_start().starts_with('{') {
        return Err(INVALID.into());
    }
    serde_json::from_str(text).map_err(|_| INVALID.into())
}

fn prose(text: &str, max: usize) -> Result<()> {
    if text.is_empty()
        || text != text.trim()
        || text.chars().count() > max
        || !text
            .chars()
            .all(|ch| ch.is_alphanumeric() || " .,_-!?，。、“”‘’（）《》：；！？…·".contains(ch))
    {
        return Err(INVALID.into());
    }
    Ok(())
}

impl Service {
    fn entry(self, source: &'static str) -> Result<Entry> {
        let needs_key = match (self.name.as_str(), self.url.as_str(), self.auth.as_str()) {
            // https://learn.microsoft.com/en-us/training/support/mcp
            ("Microsoft-Learn", "https://learn.microsoft.com/api/mcp", "anonymous") => false,
            // https://docs.devin.ai/work-with-devin/deepwiki-mcp
            ("DeepWiki", "https://mcp.deepwiki.com/mcp", "anonymous") => false,
            // https://context7.com/docs/resources/all-clients
            ("Context7", "https://mcp.context7.com/mcp", "bearer") => true,
            _ => return Err(INVALID.into()),
        };
        prose(&self.description, 240)?;
        if !skills::passive(&self.description) {
            return Err(INVALID.into());
        }
        let target = Target::HttpsOrLoopback { url: self.url };
        // Validate against the same rules as saving. No credentials or I/O.
        Profile::new(&self.name, target.clone(), false, "", "").map_err(|_| INVALID)?;
        Ok(Entry::mcp(source, self.name, target, needs_key).described(self.description))
    }
}

impl Skill {
    fn entry(self, source: &'static str) -> Result<Entry> {
        prose(&self.name, 64)?;
        prose(&self.description, 240)?;
        if !(1..=16).contains(&self.steps.len()) {
            return Err(INVALID.into());
        }
        // The catalog cannot supply raw front matter, a command, files or a
        // URL. Quote both scalars and generate a plain numbered prompt only.
        let mut body = format!(
            "---\nname: {}\ndescription: {}\ntype: prompt_template\n---\n",
            json!(self.name),
            json!(self.description)
        );
        for (i, step) in self.steps.iter().enumerate() {
            prose(step, 400)?;
            body.push_str(&format!("\n{}. {step}", i + 1));
        }
        let (_, name, description) = skills::checked(&body).ok_or(INVALID)?;
        Ok(Entry::skill(source, name, description, body))
    }
}

fn parse(bytes: &[u8], source: &'static str) -> Result<Vec<Entry>> {
    if bytes.len() > LIMIT {
        return Err(INVALID.into());
    }
    let catalog: Catalog<'_> = object(std::str::from_utf8(bytes).map_err(|_| INVALID)?)?;
    if !(catalog.version == 1
        && (1..=3).contains(&catalog.mcp.len())
        && (1..=32).contains(&catalog.skills.len()))
    {
        return Err(INVALID.into());
    }
    let mut entries = Vec::new();
    for item in catalog.mcp {
        entries.push(object::<Service>(item.get())?.entry(source)?);
    }
    for item in catalog.skills {
        entries.push(object::<Skill>(item.get())?.entry(source)?);
    }
    let mut names = HashSet::new();
    if !entries.iter().all(|e| names.insert(e.name.to_lowercase())) {
        return Err(INVALID.into());
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{hub::Kind, store::host_resources::import::Prepared, transport::fixture};
    use std::io::{BufRead, BufReader, Write};

    #[test]
    fn bundled_catalog_is_installable_and_requires_the_expected_auth() {
        let entries = bundled();
        assert_eq!(entries.len(), 7);
        let mut services = Vec::new();
        for entry in entries {
            assert!(!entry.description.is_empty());
            match entry.kind {
                Kind::Mcp(Target::HttpsOrLoopback { url }, key) => services.push((url, key)),
                Kind::Skill(body) => {
                    let Prepared::Skill(doc) = Prepared::skill(body).unwrap() else {
                        panic!()
                    };
                    assert_eq!(doc.meta["name"], entry.name);
                    assert_eq!(doc.meta["description"], entry.description);
                    assert_eq!(doc.meta["type"], "prompt_template");
                    assert_eq!(doc.body.trim().lines().count(), 5);
                }
                _ => panic!("Only HTTPS and text prompts belong in the official catalog"),
            }
        }
        assert_eq!(
            services,
            [
                ("https://learn.microsoft.com/api/mcp".to_owned(), false),
                ("https://mcp.deepwiki.com/mcp".to_owned(), false),
                ("https://mcp.context7.com/mcp".to_owned(), true),
            ]
        );
    }

    #[test]
    fn rejects_the_whole_document_on_unknown_ambiguous_or_unsafe_content() {
        let valid: serde_json::Value = serde_json::from_slice(BUNDLED).unwrap();
        for (path, replacement) in [
            ("/version", json!(2)),
            ("/mcp", json!([])),
            ("/mcp/0", valid["mcp"][1].clone()),
            ("/mcp/0", json!({"name":"test","command":"python"})),
            ("/mcp/0/url", json!("http://127.0.0.1:8080")),
            (
                "/mcp/0/url",
                json!("https://learn.microsoft.com/api/mcp?token=123"),
            ),
            ("/mcp/0/url", json!("https://other.example.org/mcp")),
            ("/mcp/0/auth", json!("bearer")),
            ("/mcp/2/auth", json!("anonymous")),
            ("/mcp/2/description", json!("Bearer no-secret")),
            ("/skills/0", json!(["name", "text", ["note"]])),
            ("/skills/0/name", json!("deepwiki")),
            ("/skills/1/name", valid["skills"][0]["name"].clone()),
            (
                "/skills/0/description",
                json!("描述\n---\ntype: tool_chain"),
            ),
            ("/skills/0/steps", json!([])),
            ("/skills/0/steps/0", json!("密钥：not-a-key")),
            ("/skills/0/steps/0", json!("https://example.org/script")),
            ("/skills/0/steps/0", json!("\u{202e}乱序")),
            ("/skills/0/steps/0", json!("请".repeat(401))),
        ] {
            let mut item = valid.clone();
            *item.pointer_mut(path).unwrap() = replacement;
            assert!(
                parse(item.to_string().as_bytes(), "test").is_err(),
                "{path}"
            );
        }
        let mut item = valid.clone();
        item["mcp"][0]["headers"] = json!({"Authorization":"key"});
        assert!(parse(item.to_string().as_bytes(), "test").is_err());
        let mut item = valid.clone();
        item["skills"][0]["hooks"] = json!([]);
        assert!(parse(item.to_string().as_bytes(), "test").is_err());
        let duplicate =
            valid
                .to_string()
                .replacen("\"name\":", "\"n\\u0061me\":\"ignored\",\"name\":", 1);
        assert!(parse(duplicate.as_bytes(), "test").is_err());
        let mut padded = BUNDLED.to_vec();
        padded.resize(LIMIT + 1, b' ');
        assert!(parse(&padded, "test").is_err());
    }

    #[test]
    fn refresh_is_anonymous_and_rejects_redirects_and_wrong_formats() {
        assert!(matches!(online(&AtomicBool::new(true)), Err(e) if e.contains("取消")));
        for (status, mime, accept) in [
            ("200 OK", "text/plain; charset=utf-8", true),
            ("200 OK", "application/json", true),
            ("200 OK", "text/html", false),
            ("302 Found", "text/plain", false),
            ("404 Not Found", "text/plain", false),
        ] {
            let (peer, server) = fixture::tls(HOSTNAME, move |mut socket| {
                let mut reader = BufReader::new(&mut socket);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
                }
                assert!(headers.starts_with(
                    "GET /nehcuh/cmspark-rust/main/desktop/assets/catalog/v1.json HTTP/1.1\r\n"
                ));
                let headers = headers.to_ascii_lowercase();
                assert!(headers.contains("host: raw.githubusercontent.com\r\n"));
                for forbidden in ["cookie", "authorization", "api-key", "bearer "] {
                    assert!(!headers.contains(forbidden));
                }
                let mut item: serde_json::Value = serde_json::from_slice(BUNDLED).unwrap();
                item["skills"][0]["description"] = json!("已更新说明");
                let body = item.to_string();
                write!(socket,
                    "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nLocation: https://untrusted.test/\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
                socket.flush().unwrap();
            });
            let mut target = TlsTarget::new(HOSTNAME.to_owned(), 443);
            target.fixture = Some(peer);
            let result = fetch(target, &AtomicBool::new(false));
            server.join().unwrap();
            if accept {
                let list = result.unwrap();
                assert!(
                    list.iter()
                        .any(|e| e.is_skill() && e.description == "已更新说明")
                );
            } else {
                assert!(result.is_err());
            }
        }
    }
}
