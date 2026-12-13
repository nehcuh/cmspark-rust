//! Manual release checks. Only an explicitly requested and verified Native zip
//! can be saved. Never unpack, execute, or replace an application.
#[cfg(all(target_os = "macos", feature = "native-runtime"))]
pub mod download;
use crate::transport::{self, TlsTarget};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Request, StatusCode,
    body::Bytes,
    header::{ACCEPT, CONNECTION, CONTENT_TYPE, HOST, USER_AGENT},
};
use serde::Deserialize;
use std::{
    fmt,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::timeout;

const HOSTNAME: &str = "api.github.com";
const API_PATH: &str = "/repos/nehcuh/cmspark/releases/latest";
const API_RELEASES: &str = "https://api.github.com/repos/nehcuh/cmspark/releases";
const RELEASES: &str = "https://github.com/nehcuh/cmspark/releases";
const INVALID: &str = "无法核对正式发布信息，请到 GitHub 发布页确认。";
const CANCELLED: &str = "已取消检查。";
const MAX_METADATA: usize = 1024 * 1024;
const BUILD: Option<&str> = option_env!("CMSPARK_NATIVE_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Version(u32, u32, u32);

impl Version {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let mut parts = raw.split('.');
        let mut component = || {
            let s = parts.next()?;
            if (s.len() > 1 && s.starts_with('0')) || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            s.parse::<u32>().ok()
        };
        let version = Self(component()?, component()?, component()?);
        parts.next().is_none().then_some(version)
    }

    fn page(self) -> String {
        format!("{RELEASES}/tag/v{self}")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.0, self.1, self.2)
    }
}

pub(crate) fn installed() -> Option<Version> {
    // package-macos.sh exports the lockstep version. Unpackaged builds get the
    // same source-of-truth at compile time without invoking Node at startup.
    static VERSION: OnceLock<Option<Version>> = OnceLock::new();
    *VERSION.get_or_init(|| {
        if let Some(build) = BUILD {
            return Version::parse(build);
        }
        #[derive(Deserialize)]
        struct Source {
            version: String,
        }
        let source: Source =
            serde_json::from_str(include_str!("../../../companion/package.json")).ok()?;
        Version::parse(&source.version)
    })
}

pub fn build_label() -> String {
    match installed() {
        Some(v) if BUILD.is_some() => format!("CMspark Native {v}"),
        Some(v) => format!("CMspark Native {v} · 开发构建"),
        None => "CMspark Native · 版本未知".into(),
    }
}

fn platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("arm64"),
        ("macos", "x86_64") => Some("x86_64"),
        ("linux", "x86_64") => Some("linux-x64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        ("windows", "x86_64") => Some("windows-x64"),
        _ => None,
    }
}

#[derive(Deserialize)]
struct Metadata {
    id: u64,
    url: String,
    html_url: String,
    tag_name: String,
    draft: bool,
    prerelease: bool,
    published_at: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    id: u64,
    url: String,
    browser_download_url: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Native {
    Absent,
    NoDigest,
    Published {
        name: String,
        sha256: String,
        id: u64,
        size: u64,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct Release {
    version: Version,
    native: Native,
}

impl Release {
    fn parse(data: &[u8], arch: Option<&str>) -> Result<Self, String> {
        let meta: Metadata = serde_json::from_slice(data).map_err(|_| INVALID)?;
        let version = meta
            .tag_name
            .strip_prefix('v')
            .and_then(Version::parse)
            .ok_or(INVALID)?;
        if meta.draft
            || meta.prerelease
            || meta.id == 0
            || chrono::DateTime::parse_from_rfc3339(&meta.published_at).is_err()
            || meta.url != format!("{API_RELEASES}/{}", meta.id)
            || meta.html_url != version.page()
        {
            return Err(INVALID.into());
        }
        let mut native = Native::Absent;
        if let Some(arch) = arch {
            // Require the exact standalone platform and architecture. Only
            // the macOS packages have a disk-image fallback.
            let extensions: &[&str] = match arch {
                "windows-x64" | "linux-x64" | "linux-arm64" => &["zip"],
                "arm64" | "x86_64" => &["zip", "dmg"],
                _ => &[],
            };
            for extension in extensions {
                let name = format!("CMspark-Native-v{version}-{arch}.{extension}");
                let mut matches = meta.assets.iter().filter(|item| item.name == name);
                let Some(asset) = matches.next() else {
                    continue;
                };
                if matches.next().is_some()
                    || asset.id == 0
                    || asset.size == 0
                    || asset.state != "uploaded"
                    || asset.url != format!("{API_RELEASES}/assets/{}", asset.id)
                    || asset.browser_download_url
                        != format!("{RELEASES}/download/v{version}/{name}")
                {
                    return Err(INVALID.into());
                }
                let Some(digest) = asset.digest.as_deref() else {
                    native = Native::NoDigest;
                    continue;
                };
                let sha256 = digest
                    .strip_prefix("sha256:")
                    .filter(|s| {
                        s.len() == 64
                            && s.bytes().all(|b| b.is_ascii_hexdigit())
                            && s.bytes().any(|b| b != b'0')
                    })
                    .ok_or(INVALID)?;
                native = Native::Published {
                    id: asset.id,
                    size: asset.size,
                    name,
                    sha256: sha256.to_ascii_lowercase(),
                };
                break;
            }
        }
        Ok(Self { version, native })
    }

    pub fn summary(&self) -> String {
        let tag = format!("正式版 {}", self.version);
        match &self.native {
            Native::Absent => format!("{tag} 未提供适用于本机的独立版安装包。"),
            Native::NoDigest => format!("{tag} 的独立版缺少 SHA-256，请手动核对来源。"),
            Native::Published { .. } => match installed() {
                Some(local) if self.version > local => {
                    format!("{tag} 提供新版独立包，请核对文件摘要和签名。")
                }
                Some(local) if self.version == local => format!("本机版本号与{tag}一致。"),
                Some(_) => format!("本机版本号高于{tag}，建议保留当前版本。"),
                None => format!("{tag} 已发布，请手动核对版本和签名。"),
            },
        }
    }

    /// This is the digest declared by GitHub, not verification of a local file.
    pub fn checksum(&self) -> Option<String> {
        match &self.native {
            Native::Published { name, sha256, .. } => Some(format!("{sha256}  {name}")),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct State {
    #[cfg(all(target_os = "macos", feature = "native-runtime"))]
    pub download: download::State,
    pending: Option<Arc<AtomicBool>>,
    pub last: Option<Release>,
    pub error: Option<String>,
}

impl State {
    pub fn downloading(&self) -> bool {
        #[cfg(all(target_os = "macos", feature = "native-runtime"))]
        {
            self.download.active.is_some()
        }
        #[cfg(not(all(target_os = "macos", feature = "native-runtime")))]
        {
            false
        }
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn start(&mut self) -> Option<Arc<AtomicBool>> {
        if self.busy() || self.downloading() {
            return None;
        }
        #[cfg(all(target_os = "macos", feature = "native-runtime"))]
        {
            self.download.message.clear();
        }
        let flag = Arc::new(AtomicBool::new(false));
        self.pending = Some(flag.clone());
        self.error = None;
        Some(flag)
    }

    pub fn cancel(&mut self) {
        #[cfg(all(target_os = "macos", feature = "native-runtime"))]
        if let Some(job) = &self.download.active {
            job.cancel();
        }
        if let Some(flag) = self.pending.take() {
            flag.store(true, Ordering::Release);
            self.error = Some(CANCELLED.into());
        }
    }

    pub fn finish(&mut self, flag: &Arc<AtomicBool>, result: Result<Release, String>) {
        if !self
            .pending
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, flag))
        {
            return;
        }
        self.pending = None;
        match result {
            Ok(release) => self.last = Some(release),
            Err(error) => self.error = Some(error),
        }
    }

    pub fn page(&self) -> String {
        self.last
            .as_ref()
            .filter(|_| self.error.is_none() && !self.busy())
            .map_or_else(|| RELEASES.to_owned(), |release| release.version.page())
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub fn check(cancel: &AtomicBool) -> Result<Release, String> {
    fetch(
        TlsTarget::new(HOSTNAME.to_string(), 443),
        cancel,
        platform(),
    )
}

fn fetch(target: TlsTarget, cancel: &AtomicBool, arch: Option<&str>) -> Result<Release, String> {
    let active = || {
        if cancel.load(Ordering::Acquire) {
            Err(CANCELLED.to_owned())
        } else {
            Ok(())
        }
    };
    transport::run(active, async {
        timeout(Duration::from_secs(12), async {
            let request = Request::get(API_PATH)
                .header(HOST, HOSTNAME)
                .header(USER_AGENT, "CMspark-Native-Release-Check")
                .header(ACCEPT, "application/vnd.github+json")
                .header("x-github-api-version", "2026-03-10")
                .header(CONNECTION, "close")
                .body(Full::new(Bytes::new()))
                .map_err(|_| INVALID)?;
            let response = transport::exchange(target.connect().await?, request, active).await?;
            match response.status() {
                StatusCode::OK => {}
                StatusCode::NOT_FOUND => return Err("尚未找到可用的正式发布。".into()),
                StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
                    return Err("GitHub 暂时限制访问，请稍后再试。".into());
                }
                code if code.is_redirection() => {
                    return Err("已拒绝发布查询重定向，请手动核对来源。".into());
                }
                _ => return Err("无法读取 GitHub 发布信息，请稍后再试。".into()),
            }
            let mime = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .and_then(|s| s.split(';').next())
                .map(str::trim);
            if !matches!(
                mime,
                Some("application/json" | "application/vnd.github+json")
            ) {
                return Err(INVALID.into());
            }
            let body = Limited::new(response.into_body(), MAX_METADATA)
                .collect()
                .await
                .map_err(|_| INVALID)?
                .to_bytes();
            Release::parse(&body, arch)
        })
        .await
        .map_err(|_| "访问 GitHub 超时，请稍后再试。")?
    })
}

#[cfg(test)]
mod tests;
