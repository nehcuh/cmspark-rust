use super::{
    Entry, INVALID, Offer, Result, package_part, public_https, read, scoped_package, skills,
};
use crate::execution::profile::{Profile, Target};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{collections::HashSet, sync::atomic::AtomicBool};

#[derive(Deserialize)]
struct Results {
    servers: Vec<Row>,
}
#[derive(Deserialize)]
struct Row {
    server: Server,
    #[serde(rename = "_meta")]
    metadata: Option<Metadata>,
}
#[derive(Deserialize)]
struct Metadata {
    #[serde(rename = "io.modelcontextprotocol.registry/official")]
    details: Option<Details>,
}
#[derive(Deserialize)]
struct Details {
    status: String,
    #[serde(rename = "isLatest")]
    latest: bool,
}
#[derive(Deserialize)]
struct Server {
    name: String,
    description: String,
    remotes: Option<Vec<Remote>>,
    // Package schemas vary by registry and runtime. One unsupported entry must
    // not discard compatible remotes or the other servers in a search page.
    packages: Option<Box<RawValue>>,
}
#[derive(Deserialize)]
struct Package {
    #[serde(rename = "registryType")]
    registry: String,
    identifier: String,
    version: String,
    transport: Transport,
}
#[derive(Deserialize)]
struct Transport {
    #[serde(rename = "type")]
    kind: String,
}
#[derive(Deserialize)]
struct Remote {
    #[serde(rename = "type")]
    transport: String,
    url: String,
    #[serde(default)]
    headers: Vec<serde::de::IgnoredAny>,
    #[serde(default)]
    variables: Option<serde::de::IgnoredAny>,
}

fn service(name: &str, url: &str, pasted: bool) -> Option<Entry> {
    if url.len() > 240 || !public_https(url) {
        return None;
    }
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(40)
        .collect();
    let target = Target::HttpsOrLoopback { url: url.into() };
    Profile::new(&name, target.clone(), false, "", "").ok()?;
    Some(Entry::mcp(
        if pasted {
            "粘贴的地址"
        } else {
            "MCP Registry"
        },
        name,
        target,
        false,
    ))
}

pub(super) fn pasted(term: &str) -> Result<Offer> {
    let config = if term.starts_with('{') {
        Some(crate::hub::local::pasted_remote(term).ok_or("只支持一个仅含 url 和可选 type 的 mcpServers 条目。不要粘贴密钥、请求头、环境变量或命令。")?)
    } else {
        None
    };
    let url = config.as_ref().map(|(_, url)| url.as_str()).unwrap_or(term);
    let error = "请粘贴服务商的 HTTPS MCP 端点，不要粘贴目录网页、密钥、查询参数或安装命令。";
    let (_, host, _) = crate::transport::https_destination(url).ok_or(error)?;
    if ["mcp.so", "www.mcp.so", "registry.modelcontextprotocol.io"].contains(&host) {
        return Err(error.into());
    }
    let name = config
        .as_ref()
        .map(|(name, _)| name.as_str())
        .unwrap_or(host);
    let entry = service(name, url, true).ok_or(error)?;
    Ok(Offer::Service {
        publisher: host.into(),
        entry,
    })
}

pub(super) fn search(
    source: &str,
    keyword: &str,
    exact: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Vec<Offer>> {
    let mut params = vec![("version", "latest"), ("limit", "50")];
    if !keyword.is_empty() {
        params.push(("search", keyword));
    }
    let data = read(source, &params, 1024 * 1024, cancel)?;
    parse(&data, exact)
}

fn package_version(version: &str) -> bool {
    fn labels(part: &str) -> bool {
        part.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    }
    if version.len() > 64 || !skills::passive(version) {
        return false;
    }
    let (release, build) = version.split_once('+').unwrap_or((version, "0"));
    let (core, pre) = release.split_once('-').unwrap_or((release, "0"));
    crate::updates::Version::parse(core).is_some() && labels(pre) && labels(build)
}

fn packages(data: &RawValue) -> impl Iterator<Item = Package> {
    serde_json::from_str::<Vec<&RawValue>>(data.get())
        .unwrap_or_default()
        .into_iter()
        .take(8)
        .filter_map(|item| serde_json::from_str::<Package>(item.get()).ok())
        .filter(|p| {
            p.registry == "npm"
                && p.transport.kind == "stdio"
                && p.identifier.len() <= 80
                && (scoped_package(&p.identifier).is_some()
                    || package_part(&p.identifier) && skills::passive(&p.identifier))
                && package_version(&p.version)
        })
}

pub(super) fn parse(data: &[u8], exact: Option<&str>) -> Result<Vec<Offer>> {
    let rows: Results = serde_json::from_slice(data).map_err(|_| INVALID)?;
    let mut endpoints = HashSet::new();
    let mut identifiers = HashSet::new();
    let mut offers = Vec::new();
    for row in rows.servers.into_iter().take(50) {
        if !row
            .metadata
            .and_then(|m| m.details)
            .is_some_and(|d| d.latest && d.status == "active")
        {
            continue;
        }
        let publisher = row.server.name;
        let Some((namespace, slug)) = publisher.split_once('/') else {
            continue;
        };
        if publisher.len() > 180
            || namespace.is_empty()
            || slug.is_empty()
            || !namespace
                .bytes()
                .chain(slug.bytes())
                .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
            || !skills::passive(&publisher)
        {
            continue;
        }
        let description = row.server.description;
        let description = if description.len() <= 512
            && !description.chars().any(char::is_control)
            && skills::passive(&description)
        {
            description
        } else {
            String::new()
        };
        if let Some(data) = row.server.packages {
            for package in packages(&data) {
                if exact.is_some_and(|name| name != package.identifier)
                    || !identifiers.insert(package.identifier.clone())
                {
                    continue;
                }
                offers.push(Offer::Npm {
                    publisher: publisher.clone(),
                    identifier: package.identifier,
                    version: package.version,
                    description: description.clone(),
                });
            }
        }
        if exact.is_some() {
            continue;
        }
        for remote in row.server.remotes.unwrap_or_default().into_iter().take(8) {
            if remote.transport != "streamable-http"
                || !remote.headers.is_empty()
                || remote.variables.is_some()
            {
                continue;
            }
            let Some(mut entry) = service(slug, &remote.url, false) else {
                continue;
            };
            if !endpoints.insert(remote.url) {
                continue;
            }
            entry.description = description;
            offers.push(Offer::Service {
                publisher: publisher.clone(),
                entry,
            });
            break;
        }
    }
    offers.truncate(50);
    Ok(offers)
}
