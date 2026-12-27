//! Layer 2 & Layer 3 egress isolation:
//! - Exclusive per-task local filtering proxy (`127.0.0.1:<ephemeral>`) supporting
//!   HTTP/1.1 forwarding and HTTPS `CONNECT` tunneling with ZERO direct fallback.
//! - Hop-by-hop anti-SSRF host + DNS + IP validation reusing `crate::transport::public_ip`.
//! - Strict process/profile/proxy separation between `PublicHeadless` and opt-in
//!   `EnterpriseIntranetHeadless` (default OFF, explicit origin allowlist only).
//! - OS PID-tree socket ownership verification (Windows `GetExtendedTcpTable` +
//!   `CreateToolhelp32Snapshot`; Linux `/proc/net/tcp` + `/proc/<pid>`).
//! - `ProxyLedger` recording every authorized upstream egress so Layer 3
//!   Continuous Proxy Attestation can verify every CDP `Network.responseReceived`
//!   genuinely traversed this task's exclusive filtering proxy.

use super::ip::public_ip;
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener as StdTcpListener},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, lookup_host},
    time::timeout,
};
use url::Url;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_ACTIVE_CONNS: usize = 64;
const IO_TIMEOUT: Duration = Duration::from_secs(15);

/// Explicit allowlist for opt-in `EnterpriseIntranetHeadless` mode.
/// Empty by default (denies all hosts until explicitly configured).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnterpriseAllowlist {
    /// Allowed `(lowercase_host, port)` pairs.
    pub origins: BTreeSet<(String, u16)>,
}

impl EnterpriseAllowlist {
    pub fn from_urls(urls: &[&str]) -> Result<Self, String> {
        let mut origins = BTreeSet::new();
        for raw in urls {
            let parsed = Url::parse(raw).map_err(|_| "企业内网白名单地址无效")?;
            if !matches!(parsed.scheme(), "http" | "https")
                || !parsed.username().is_empty()
                || parsed.password().is_some()
            {
                return Err("企业内网白名单仅支持无凭据的 HTTP/HTTPS 来源".into());
            }
            let host = parsed
                .host_str()
                .ok_or("企业内网白名单缺少主机名")?
                .to_ascii_lowercase();
            let port = parsed
                .port_or_known_default()
                .ok_or("企业内网白名单缺少端口")?;
            origins.insert((host, port));
        }
        Ok(Self { origins })
    }

    pub fn allows(&self, host: &str, port: u16) -> bool {
        self.origins.contains(&(host.to_ascii_lowercase(), port))
    }
}

/// Egress network policy enforced identically by BOTH CDP `Fetch.enable` and
/// the exclusive local filtering proxy.
#[derive(Clone, Debug)]
pub enum EgressPolicy {
    /// Production public browsing: strict public domain + globally routable public IPs only.
    Public,
    /// Opt-in Enterprise Intranet browsing: strictly limited to `allowlist` origins.
    /// NEVER mixed with `Public`.
    EnterpriseIntranet(EnterpriseAllowlist),
    /// Test-only loopback fixture policy: allows ONLY explicitly specified `127.0.0.1`
    /// ports while STILL enforcing strict anti-SSRF denial for all other loopback/private/
    /// metadata/link-local targets (proving real Chrome + real filtering proxy + real Fetch.enable).
    #[cfg(test)]
    TestLoopback { allowed_ports: BTreeSet<u16> },
}

impl EgressPolicy {
    /// Validate a host + port BEFORE DNS resolution, and validate ALL resolved IPs
    /// AFTER DNS resolution. Returns the pinned validated `SocketAddr` list.
    pub fn validate_host_syntax(&self, host: &str, port: u16) -> Result<(), String> {
        if host.is_empty() || host.len() > 253 || port == 0 {
            return Err("目标主机或端口无效".into());
        }
        let lower = host.trim_matches(['[', ']']).to_ascii_lowercase();
        match self {
            Self::Public => {
                if !matches!(port, 80 | 443) {
                    return Err("公开无头浏览器仅允许访问标准 80/443 端口".into());
                }
                if let Ok(ip) = lower.parse::<IpAddr>() {
                    if !public_ip(ip) {
                        return Err("已拦截非公网 IP 访问请求（反 SSRF）".into());
                    }
                    return Ok(());
                }
                if !valid_public_hostname(&lower) {
                    return Err("已拦截内网/保留域名访问请求（反 SSRF）".into());
                }
                Ok(())
            }
            Self::EnterpriseIntranet(allow) => {
                if allow.allows(&lower, port) {
                    Ok(())
                } else {
                    Err("目标不在企业内网显式白名单内，已拒绝访问".into())
                }
            }
            #[cfg(test)]
            Self::TestLoopback { allowed_ports } => {
                if (lower == "127.0.0.1" || lower == "::1") && allowed_ports.contains(&port) {
                    Ok(())
                } else {
                    // Anything outside the explicit test fixture port falls back to strict
                    // public anti-SSRF rejection so SSRF negative tests hit real blocks!
                    if let Ok(ip) = lower.parse::<IpAddr>() {
                        if !public_ip(ip) {
                            return Err("已拦截非公网 IP 访问请求（反 SSRF）".into());
                        }
                        if matches!(port, 80 | 443) {
                            return Ok(());
                        }
                    }
                    Err("已拦截非允许目标访问请求（反 SSRF）".into())
                }
            }
        }
    }

    pub fn validate_resolved_ips(
        &self,
        host: &str,
        port: u16,
        addrs: &[SocketAddr],
    ) -> Result<Vec<SocketAddr>, String> {
        if addrs.is_empty() {
            return Err("无法解析目标域名".into());
        }
        match self {
            Self::Public => {
                if addrs.iter().any(|a| !public_ip(a.ip())) {
                    return Err("域名解析包含非公网地址，未打开网页。请检查网址和当前网络的 DNS 或代理设置，再重试。".into());
                }
                Ok(addrs.to_vec())
            }
            Self::EnterpriseIntranet(allow) => {
                let lower = host.trim_matches(['[', ']']).to_ascii_lowercase();
                if !allow.allows(&lower, port) {
                    return Err("目标不在企业内网显式白名单内，已拒绝访问".into());
                }
                Ok(addrs.to_vec())
            }
            #[cfg(test)]
            Self::TestLoopback { allowed_ports } => {
                let lower = host.trim_matches(['[', ']']).to_ascii_lowercase();
                if lower == "127.0.0.1"
                    && allowed_ports.contains(&port)
                    && addrs
                        .iter()
                        .all(|a| a.ip().is_loopback() && a.port() == port)
                {
                    return Ok(addrs.to_vec());
                }
                if addrs.iter().any(|a| !public_ip(a.ip())) {
                    return Err("域名解析包含非公网地址，已按反 SSRF 策略拦截".into());
                }
                Ok(addrs.to_vec())
            }
        }
    }

    /// Synchronous request-level URL gate used by CDP `Fetch.requestPaused`
    /// (`docs/ROADMAP.md` §3.6 Plane 2 #2).
    pub fn check_cdp_request_url(&self, raw_url: &str, is_document: bool) -> Result<(), String> {
        let lower = raw_url.to_ascii_lowercase();
        if lower == "about:blank" {
            return Ok(());
        }
        if lower.starts_with("data:") || lower.starts_with("blob:") {
            if is_document {
                return Err("禁止顶层文档导航至 data:/blob: 地址".into());
            }
            return Ok(());
        }
        let parsed = Url::parse(raw_url).map_err(|_| "无效的请求地址")?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(format!("已拦截非 HTTP(S) 协议请求: {}", parsed.scheme()));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err("已拦截含凭据的 URL 请求".into());
        }
        let host = parsed.host_str().ok_or("请求地址缺少主机名")?;
        let port = parsed.port_or_known_default().ok_or("请求地址缺少端口")?;
        self.validate_host_syntax(host, port)?;
        // Perform synchronous DNS check for non-IP hostnames in `Fetch.requestPaused`
        // so private/metadata DNS rebinding targets are blocked BEFORE leaving Chromium!
        let clean_host = host.trim_matches(['[', ']']);
        if clean_host.parse::<IpAddr>().is_err() {
            use std::net::ToSocketAddrs;
            let addrs: Vec<SocketAddr> = (clean_host, port)
                .to_socket_addrs()
                .map_err(|_| "域名解析失败，已拒绝请求")?
                .collect();
            self.validate_resolved_ips(clean_host, port, &addrs)?;
        }
        Ok(())
    }
}

pub(crate) fn valid_public_hostname(host: &str) -> bool {
    if host.is_empty()
        || host.len() > 253
        || host.contains(':')
        || !host.contains('.')
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".localdomain")
    {
        return false;
    }
    let Some(tld) = host.rsplit('.').next() else {
        return false;
    };
    if matches!(
        tld,
        "internal" | "test" | "onion" | "invalid" | "home" | "lan" | "arpa" | "example" | "corp"
    ) || !tld.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

const MAX_PENDING_HTTP_CREDITS: usize = 512;
const MAX_GLOBAL_TOKEN_CANCELLATIONS: usize = 512;
const HTTP_CREDIT_TTL: Duration = Duration::from_secs(30);
const HTTP_CREDIT_SKEW: Duration = Duration::from_secs(2);
const CONNECT_TUNNEL_GRACE: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
struct HttpCredit {
    id: u64,
    target: String,
    token: Option<String>,
    recorded_at: Instant,
}

/// Ledger entry proving upstream `(host, port)` activity genuinely passed
/// through THIS task's exclusive filtering proxy (Layer 3 request-level attestation).
#[derive(Clone, Debug)]
pub struct LedgerEntry {
    pub host: String,
    pub port: u16,
    pub resolved_ips: BTreeSet<IpAddr>,
    pub owner_pid: u32,
    pub count: u64,
    pub last_seen: Instant,
    /// Unconsumed per-request plain-HTTP target paths (`path[?query]`) with
    /// timestamps, unique per-request tokens, and IDs (`P1 #7`).
    pending_http_targets: VecDeque<HttpCredit>,
    /// Strictly segregated plain `ws://` WebSocket upgrade credits so WebSocket
    /// attestation can NEVER consume a tokenized plain-HTTP credit (`P1 #7`).
    pending_ws_targets: VecDeque<HttpCredit>,
    /// Live `CONNECT` tunnel count for HTTPS/WSS streams to this `(host, port)`.
    active_connect_tunnels: usize,
    /// Timestamp of the most recent `CONNECT` tunnel close for brief CDP
    /// response-buffering grace right as a tunnel terminates.
    last_connect_closed: Option<Instant>,
}

/// RAII guard tracking an active HTTPS/WSS `CONNECT` tunnel in `ProxyLedger`.
pub(crate) struct ConnectTunnelGuard {
    ledger: Arc<ProxyLedger>,
    key: (String, u16),
}

impl Drop for ConnectTunnelGuard {
    fn drop(&mut self) {
        let mut guard = self
            .ledger
            .entries
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&self.key) {
            entry.active_connect_tunnels = entry.active_connect_tunnels.saturating_sub(1);
            entry.last_connect_closed = Some(Instant::now());
        }
    }
}

#[derive(Debug, Default)]
pub struct ProxyLedger {
    entries: RwLock<HashMap<(String, u16), LedgerEntry>>,
    /// Globally bounded (`MAX_GLOBAL_TOKEN_CANCELLATIONS`) exact per-request
    /// token cancellations recorded when CDP `Network.loadingFailed` arrives
    /// before the asynchronous proxy registers a tokenized HTTP credit (`P1 #7`).
    /// Always locked AFTER `entries`.
    pending_token_cancellations: RwLock<HashMap<String, Instant>>,
    next_credit_id: AtomicU64,
    allowed_count: AtomicU64,
    denied_count: AtomicU64,
    pid_rejected_count: AtomicU64,
}

pub(crate) fn normalized_url_without_fragment(raw: &str) -> Option<String> {
    let mut parsed = Url::parse(raw).ok()?;
    parsed.set_fragment(None);
    Some(parsed.into())
}

fn normalized_path_and_query(parsed: &Url) -> String {
    let mut out = parsed.path().to_owned();
    if out.is_empty() {
        out.push('/');
    }
    if let Some(q) = parsed.query() {
        out.push('?');
        out.push_str(q);
    }
    out
}

impl ProxyLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an individual plain-HTTP request forwarded through this proxy,
    /// returning its unique `credit_id` (or `0` if suppressed by an exact
    /// per-request `Network.loadingFailed` token cancellation — `P1 #7`).
    pub fn record_http_request(
        &self,
        host: &str,
        port: u16,
        path_and_query: &str,
        resolved: &[SocketAddr],
        owner_pid: u32,
    ) -> u64 {
        self.record_http_request_with_token(host, port, path_and_query, resolved, owner_pid, None)
    }

    pub fn record_http_request_with_token(
        &self,
        host: &str,
        port: u16,
        path_and_query: &str,
        resolved: &[SocketAddr],
        owner_pid: u32,
        token: Option<&str>,
    ) -> u64 {
        let key = (host.trim_matches(['[', ']']).to_ascii_lowercase(), port);
        // Lock ordering: ALWAYS acquire `entries` BEFORE `pending_token_cancellations`.
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        if let Some(tok) = token {
            let mut cancels = self
                .pending_token_cancellations
                .write()
                .unwrap_or_else(|e| e.into_inner());
            cancels.retain(|_, ts| ts.elapsed() <= HTTP_CREDIT_TTL);
            if cancels.remove(tok).is_some() {
                return 0;
            }
        }

        let credit_id = self.next_credit_id.fetch_add(1, Ordering::Relaxed) + 1;
        let now = Instant::now();
        let entry = guard.entry(key.clone()).or_insert_with(|| LedgerEntry {
            host: key.0,
            port,
            resolved_ips: BTreeSet::new(),
            owner_pid,
            count: 0,
            last_seen: now,
            pending_http_targets: VecDeque::new(),
            pending_ws_targets: VecDeque::new(),
            active_connect_tunnels: 0,
            last_connect_closed: None,
        });
        for addr in resolved {
            entry.resolved_ips.insert(addr.ip());
        }
        entry.owner_pid = owner_pid;
        entry.count = entry.count.saturating_add(1);
        entry.last_seen = now;
        entry
            .pending_http_targets
            .retain(|c| c.recorded_at.elapsed() <= HTTP_CREDIT_TTL);
        if entry.pending_http_targets.len() >= MAX_PENDING_HTTP_CREDITS {
            entry.pending_http_targets.pop_front();
        }
        entry.pending_http_targets.push_back(HttpCredit {
            id: credit_id,
            target: path_and_query.to_owned(),
            token: token.map(str::to_owned),
            recorded_at: now,
        });
        self.allowed_count.fetch_add(1, Ordering::Relaxed);
        credit_id
    }

    /// Record a plain `ws://` WebSocket HTTP upgrade request strictly segregated
    /// from plain-HTTP `pending_http_targets` so WS attestation can never consume
    /// a tokenized HTTP credit (`P1 #7`).
    pub fn record_ws_upgrade_request(
        &self,
        host: &str,
        port: u16,
        path_and_query: &str,
        resolved: &[SocketAddr],
        owner_pid: u32,
    ) -> u64 {
        let key = (host.trim_matches(['[', ']']).to_ascii_lowercase(), port);
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        let credit_id = self.next_credit_id.fetch_add(1, Ordering::Relaxed) + 1;
        let now = Instant::now();
        let entry = guard.entry(key.clone()).or_insert_with(|| LedgerEntry {
            host: key.0,
            port,
            resolved_ips: BTreeSet::new(),
            owner_pid,
            count: 0,
            last_seen: now,
            pending_http_targets: VecDeque::new(),
            pending_ws_targets: VecDeque::new(),
            active_connect_tunnels: 0,
            last_connect_closed: None,
        });
        for addr in resolved {
            entry.resolved_ips.insert(addr.ip());
        }
        entry.owner_pid = owner_pid;
        entry.count = entry.count.saturating_add(1);
        entry.last_seen = now;
        entry
            .pending_ws_targets
            .retain(|c| c.recorded_at.elapsed() <= HTTP_CREDIT_TTL);
        if entry.pending_ws_targets.len() >= MAX_PENDING_HTTP_CREDITS {
            entry.pending_ws_targets.pop_front();
        }
        entry.pending_ws_targets.push_back(HttpCredit {
            id: credit_id,
            target: path_and_query.to_owned(),
            token: None,
            recorded_at: now,
        });
        self.allowed_count.fetch_add(1, Ordering::Relaxed);
        credit_id
    }

    /// Revoke an HTTP or WS upgrade credit if forwarding to upstream failed (`P1 #7`).
    pub fn revoke_http_credit(&self, host: &str, port: u16, credit_id: u64) {
        if credit_id == 0 {
            return;
        }
        let key = (host.trim_matches(['[', ']']).to_ascii_lowercase(), port);
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&key) {
            entry.pending_http_targets.retain(|c| c.id != credit_id);
            entry.pending_ws_targets.retain(|c| c.id != credit_id);
        }
    }

    /// Exact 1-to-1 per-request HTTP cancellation by unique CDP Fetch correlation
    /// token (`P1 #7`). Revokes the matching credit immediately if already
    /// registered, or inserts a globally bounded tombstone (`MAX_GLOBAL_TOKEN_CANCELLATIONS`)
    /// that suppresses ONLY this exact request token — never colliding with
    /// concurrent requests or immediate retries to the same URL.
    pub fn revoke_failed_http_token(&self, token: &str) {
        if token.is_empty() {
            return;
        }
        // Lock ordering: ALWAYS acquire `entries` BEFORE `pending_token_cancellations`.
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        for entry in guard.values_mut() {
            if let Some(pos) = entry
                .pending_http_targets
                .iter()
                .position(|c| c.token.as_deref() == Some(token))
            {
                entry.pending_http_targets.remove(pos);
                return;
            }
        }
        let mut cancels = self
            .pending_token_cancellations
            .write()
            .unwrap_or_else(|e| e.into_inner());
        cancels.retain(|_, ts| ts.elapsed() <= HTTP_CREDIT_TTL);
        while cancels.len() >= MAX_GLOBAL_TOKEN_CANCELLATIONS {
            let Some(oldest_key) = cancels
                .iter()
                .min_by_key(|(_, ts)| **ts)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            cancels.remove(&oldest_key);
        }
        cancels.insert(token.to_owned(), Instant::now());
    }

    /// Revoke an already-registered unkeyed (`token == None`) HTTP credit on
    /// `Network.loadingFailed`. Never creates an ambiguous URL-based tombstone (`P1 #7`).
    pub fn revoke_failed_http_url(&self, raw_url: &str, request_started_at: Instant) {
        let Ok(parsed) = Url::parse(raw_url) else {
            return;
        };
        if parsed.scheme() != "http" {
            return;
        }
        let Some(host) = parsed.host_str() else {
            return;
        };
        let key = (
            host.trim_matches(['[', ']']).to_ascii_lowercase(),
            parsed.port_or_known_default().unwrap_or(80),
        );
        let want_target = normalized_path_and_query(&parsed);
        let min_time = request_started_at.checked_sub(HTTP_CREDIT_SKEW);
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&key)
            && let Some(pos) = entry.pending_http_targets.iter().position(|c| {
                c.token.is_none()
                    && c.target == want_target
                    && min_time.is_none_or(|min_t| c.recorded_at >= min_t)
            })
        {
            entry.pending_http_targets.remove(pos);
        }
    }

    #[cfg(test)]
    pub(crate) fn pending_ws_count_for_test(&self, host: &str, port: u16) -> usize {
        let key = (host.trim_matches(['[', ']']).to_ascii_lowercase(), port);
        self.entries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .map_or(0, |e| e.pending_ws_targets.len())
    }

    #[cfg(test)]
    pub(crate) fn pending_token_cancellations_len_for_test(&self) -> usize {
        self.pending_token_cancellations
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    #[cfg(test)]
    pub(crate) fn age_http_credits_for_test(&self, host: &str, port: u16, age: Duration) {
        let key = (host.trim_matches(['[', ']']).to_ascii_lowercase(), port);
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&key) {
            let older = Instant::now().checked_sub(age).unwrap_or_else(Instant::now);
            for c in &mut entry.pending_http_targets {
                c.recorded_at = older;
            }
        }
    }

    /// Open a tracked HTTPS/WSS `CONNECT` tunnel in this ledger.
    pub(crate) fn open_connect_tunnel(
        self: &Arc<Self>,
        host: &str,
        port: u16,
        resolved: &[SocketAddr],
        owner_pid: u32,
    ) -> ConnectTunnelGuard {
        let key = (host.trim_matches(['[', ']']).to_ascii_lowercase(), port);
        {
            let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let entry = guard.entry(key.clone()).or_insert_with(|| LedgerEntry {
                host: key.0.clone(),
                port,
                resolved_ips: BTreeSet::new(),
                owner_pid,
                count: 0,
                last_seen: now,
                pending_http_targets: VecDeque::new(),
                pending_ws_targets: VecDeque::new(),
                active_connect_tunnels: 0,
                last_connect_closed: None,
            });
            for addr in resolved {
                entry.resolved_ips.insert(addr.ip());
            }
            entry.owner_pid = owner_pid;
            entry.count = entry.count.saturating_add(1);
            entry.last_seen = now;
            entry.active_connect_tunnels = entry.active_connect_tunnels.saturating_add(1);
        }
        self.allowed_count.fetch_add(1, Ordering::Relaxed);
        ConnectTunnelGuard {
            ledger: self.clone(),
            key,
        }
    }

    #[cfg(test)]
    pub(crate) fn expire_connect_tunnel_for_test(&self, host: &str, port: u16) {
        let key = (host.trim_matches(['[', ']']).to_ascii_lowercase(), port);
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&key) {
            entry.active_connect_tunnels = 0;
            entry.last_connect_closed = Instant::now().checked_sub(Duration::from_secs(30));
        }
    }

    pub fn record_denied(&self) {
        self.denied_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_pid_rejected(&self) {
        self.pid_rejected_count.fetch_add(1, Ordering::Relaxed);
        self.denied_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn allowed_count(&self) -> u64 {
        self.allowed_count.load(Ordering::Relaxed)
    }

    pub fn denied_count(&self) -> u64 {
        self.denied_count.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn pid_rejected_count(&self) -> u64 {
        self.pid_rejected_count.load(Ordering::Relaxed)
    }

    /// Layer 3 Request-Level Continuous Proxy Attestation verifier
    /// (`docs/ROADMAP.md` §3.6 Plane 2 #3, `P1 #7`):
    /// - Non-local, non-cached remote responses MUST supply `request_started_at: Some(t)`
    ///   from a session-matched + URL-matched `Network.requestWillBeSent`.
    /// - Plain `http://` responses consume a fresh, timestamp-consistent 1-for-1
    ///   `(host, port, path[?query])` credit recorded by `handle_proxy_client`.
    /// - `https://` responses require a currently active (or recently closed
    ///   overlapping `request_started_at`) `CONNECT` tunnel in this task's ledger.
    pub fn attest_cdp_response(
        &self,
        raw_url: &str,
        remote_ip: Option<&str>,
        remote_port: Option<u16>,
        proxy_port: u16,
        from_cache: bool,
        request_started_at: Option<Instant>,
    ) -> Result<(), String> {
        self.attest_cdp_response_with_token(
            raw_url,
            remote_ip,
            remote_port,
            proxy_port,
            from_cache,
            request_started_at,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn attest_cdp_response_with_token(
        &self,
        raw_url: &str,
        remote_ip: Option<&str>,
        remote_port: Option<u16>,
        proxy_port: u16,
        from_cache: bool,
        request_started_at: Option<Instant>,
        expected_http_token: Option<&str>,
    ) -> Result<(), String> {
        let lower = raw_url.to_ascii_lowercase();
        if lower.starts_with("data:")
            || lower == "about:blank"
            || lower.starts_with("about:")
            || lower.starts_with("blob:")
        {
            return Ok(());
        }
        let parsed =
            Url::parse(raw_url).map_err(|_| "远端响应 URL 无法解析，触发代理途经核验失败")?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(format!(
                "检测到非 HTTP(S) 远端响应 ({}) 未经本地过滤代理，立即终止浏览器",
                parsed.scheme()
            ));
        }
        if !from_cache && request_started_at.is_none() {
            let safe_url = crate::host::coordinator::sanitize_display_url_str(raw_url);
            return Err(format!(
                "持续代理途经核验失败 [PROXY_ATTESTATION_UNTRACKED]：远端响应 {safe_url} 缺少匹配的请求关联记录，已立即终止浏览器。"
            ));
        }
        let host = parsed
            .host_str()
            .ok_or("远端响应缺少主机名")?
            .trim_matches(['[', ']'])
            .to_ascii_lowercase();
        let port = parsed.port_or_known_default().ok_or("远端响应缺少端口")?;

        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get_mut(&(host.clone(), port)) else {
            return Err(format!(
                "持续代理途经核验失败：远端响应 {host}:{port} 未经独占过滤代理放行账本，已立即终止浏览器。"
            ));
        };
        if !from_cache {
            let started_at = request_started_at.expect("checked above");
            if let Some(rip) = remote_ip.filter(|s| !s.is_empty()) {
                let clean_ip = rip.trim_matches(['[', ']']);
                let Ok(ip) = clean_ip.parse::<IpAddr>() else {
                    return Err(format!(
                        "持续代理途经核验失败：响应对端地址 `{rip}` 无法解析，已立即终止浏览器。"
                    ));
                };
                let via_local_proxy = ip == IpAddr::V4(Ipv4Addr::LOCALHOST)
                    && remote_port.is_none_or(|rp| rp == proxy_port);
                let matches_pinned_upstream = entry.resolved_ips.contains(&ip);
                if !via_local_proxy && !matches_pinned_upstream {
                    return Err(format!(
                        "持续代理途经核验失败：响应对端地址 {ip}:{remote_port:?} 不匹配本地过滤代理({proxy_port})或已核验上游，已立即终止浏览器。"
                    ));
                }
            }
            if parsed.scheme() == "http" {
                entry
                    .pending_http_targets
                    .retain(|c| c.recorded_at.elapsed() <= HTTP_CREDIT_TTL);
                let want_target = normalized_path_and_query(&parsed);
                let min_time = started_at.checked_sub(HTTP_CREDIT_SKEW);
                if let Some(pos) = entry.pending_http_targets.iter().position(|c| {
                    c.token.as_deref() == expected_http_token
                        && c.target == want_target
                        && min_time.is_none_or(|min_t| c.recorded_at >= min_t)
                }) {
                    entry.pending_http_targets.remove(pos);
                } else {
                    let safe_url = crate::host::coordinator::sanitize_display_url_str(raw_url);
                    return Err(format!(
                        "持续代理途经核验失败 [PROXY_ATTESTATION_UNFORWARDED]：HTTP 响应 {safe_url} 未找到精确匹配的本次代理转发记录，已立即终止浏览器。"
                    ));
                }
            } else {
                let min_close = started_at.checked_sub(HTTP_CREDIT_SKEW);
                let has_live_or_recent_tunnel = entry.active_connect_tunnels > 0
                    || entry.last_connect_closed.is_some_and(|closed| {
                        closed.elapsed() <= CONNECT_TUNNEL_GRACE
                            && min_close.is_none_or(|min_t| closed >= min_t)
                    });
                if !has_live_or_recent_tunnel {
                    return Err(format!(
                        "持续代理途经核验失败：HTTPS 响应 {host}:{port} 未对应活跃或与当前请求重叠的代理 CONNECT 隧道，已立即终止浏览器。"
                    ));
                }
            }
        }
        Ok(())
    }

    /// Attest a WebSocket upgrade target (`ws://` / `wss://`) against current
    /// proxy activity in `ProxyLedger`.
    pub fn attest_websocket_url(&self, raw_url: &str, created_at: Instant) -> Result<(), String> {
        let parsed = Url::parse(raw_url).map_err(|_| "WebSocket URL 无法解析，触发代理核验失败")?;
        if !matches!(parsed.scheme(), "ws" | "wss") {
            return Err(format!("非法 WebSocket 协议: {}", parsed.scheme()));
        }
        let host = parsed
            .host_str()
            .ok_or("WebSocket 缺少主机名")?
            .trim_matches(['[', ']'])
            .to_ascii_lowercase();
        let port = parsed.port_or_known_default().ok_or("WebSocket 缺少端口")?;
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get_mut(&(host.clone(), port)) else {
            return Err(format!(
                "持续代理途经核验失败：WebSocket {host}:{port} 未经独占过滤代理放行账本，已立即终止浏览器。"
            ));
        };
        let min_time = created_at.checked_sub(HTTP_CREDIT_SKEW);
        if parsed.scheme() == "wss" {
            let live_or_recent = entry.active_connect_tunnels > 0
                || entry.last_connect_closed.is_some_and(|closed| {
                    closed.elapsed() <= CONNECT_TUNNEL_GRACE
                        && min_time.is_none_or(|min_t| closed >= min_t)
                });
            if !live_or_recent {
                return Err(format!(
                    "持续代理途经核验失败：WSS {host}:{port} 未对应活跃代理 CONNECT 隧道，已立即终止浏览器。"
                ));
            }
            Ok(())
        } else {
            entry
                .pending_ws_targets
                .retain(|c| c.recorded_at.elapsed() <= HTTP_CREDIT_TTL);
            let want_target = normalized_path_and_query(&parsed);
            if let Some(pos) = entry.pending_ws_targets.iter().position(|c| {
                c.token.is_none()
                    && c.target == want_target
                    && min_time.is_none_or(|min_t| c.recorded_at >= min_t)
            }) {
                entry.pending_ws_targets.remove(pos);
                Ok(())
            } else {
                let safe_url = crate::host::coordinator::sanitize_display_url_str(raw_url);
                Err(format!(
                    "持续代理途经核验失败 [PROXY_ATTESTATION_WS_UNFORWARDED]：WS {safe_url} 未找到时间与路径匹配的本次代理升级请求记录，已立即终止浏览器。"
                ))
            }
        }
    }
}

/// Process-tree ownership filter enforced on every incoming proxy TCP socket.
#[derive(Debug, Default)]
pub struct PidOwnerFilter {
    worker_pid: AtomicU32,
    chrome_pid: AtomicU32,
    #[cfg(test)]
    allow_current_process_for_test: AtomicBool,
}

impl PidOwnerFilter {
    pub fn new() -> Self {
        Self {
            worker_pid: AtomicU32::new(0),
            chrome_pid: AtomicU32::new(0),
            #[cfg(test)]
            allow_current_process_for_test: AtomicBool::new(false),
        }
    }

    pub fn set_worker_pid(&self, pid: u32) {
        self.worker_pid.store(pid, Ordering::Release);
    }

    pub fn set_chrome_pid(&self, pid: u32) {
        self.chrome_pid.store(pid, Ordering::Release);
    }

    #[cfg(test)]
    pub fn allow_current_process_for_test(&self) {
        self.allow_current_process_for_test
            .store(true, Ordering::Release);
    }

    /// Resolve OS owner PID of the client TCP socket connected to `proxy_addr`
    /// and verify it strictly belongs to this task's Chrome PID tree.
    pub fn verify_peer(
        &self,
        peer_addr: SocketAddr,
        proxy_addr: SocketAddr,
    ) -> Result<u32, String> {
        let owner_pid = match lookup_local_tcp_owner_pid(peer_addr, proxy_addr) {
            Some(pid) => pid,
            None => {
                #[cfg(test)]
                if self.allow_current_process_for_test.load(Ordering::Acquire) {
                    return Ok(std::process::id());
                }
                return Err("无法核验本地代理连接的所属进程 PID（fail-closed）".into());
            }
        };
        #[cfg(test)]
        if self.allow_current_process_for_test.load(Ordering::Acquire)
            && owner_pid == std::process::id()
        {
            return Ok(owner_pid);
        }
        let chrome_pid = self.chrome_pid.load(Ordering::Acquire);
        let worker_pid = self.worker_pid.load(Ordering::Acquire);
        if chrome_pid > 1 {
            if pid_in_tree(owner_pid, chrome_pid) {
                return Ok(owner_pid);
            }
            return Err(format!(
                "拒绝非受控 Chrome 进程树连接本地过滤代理 (owner_pid={owner_pid}, chrome_pid={chrome_pid})"
            ));
        }
        if worker_pid > 1 && owner_pid != worker_pid && pid_in_tree(owner_pid, worker_pid) {
            return Ok(owner_pid);
        }
        Err(format!(
            "Chrome 进程树尚未就绪或归属不匹配，拒绝代理连接 (owner_pid={owner_pid})"
        ))
    }
}

/// Pure helper verifying whether `candidate_pid` is equal to or a descendant of
/// `root_pid` inside a parent-PID map (with cycle/depth protection).
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn is_descendant_in_map(
    candidate_pid: u32,
    root_pid: u32,
    parents: &HashMap<u32, u32>,
) -> bool {
    if candidate_pid <= 1 || root_pid <= 1 {
        return false;
    }
    let mut cur = candidate_pid;
    for _ in 0..32 {
        if cur == root_pid {
            return true;
        }
        let Some(&ppid) = parents.get(&cur) else {
            return false;
        };
        if ppid <= 1 || ppid == cur {
            return false;
        }
        cur = ppid;
    }
    false
}

#[cfg(windows)]
fn lookup_local_tcp_owner_pid(peer_addr: SocketAddr, proxy_addr: SocketAddr) -> Option<u32> {
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
            TCP_TABLE_OWNER_PID_CONNECTIONS,
        },
        Networking::WinSock::AF_INET,
    };

    let (IpAddr::V4(client_ip), IpAddr::V4(server_ip)) = (peer_addr.ip(), proxy_addr.ip()) else {
        return None;
    };
    let client_ip_nbo = u32::from_ne_bytes(client_ip.octets());
    let server_ip_nbo = u32::from_ne_bytes(server_ip.octets());
    let client_port_nbo = u32::from(peer_addr.port().to_be());
    let server_port_nbo = u32::from(proxy_addr.port().to_be());

    let mut size: u32 = 0;
    // SAFETY: query required buffer size for IPv4 TCP owner-PID table.
    let rc0 = unsafe {
        GetExtendedTcpTable(
            null_mut(),
            &mut size,
            0,
            u32::from(AF_INET),
            TCP_TABLE_OWNER_PID_CONNECTIONS,
            0,
        )
    };
    if rc0 != ERROR_INSUFFICIENT_BUFFER || size < size_of::<MIB_TCPTABLE_OWNER_PID>() as u32 {
        return None;
    }
    // Allocate 4-byte aligned storage with retry in case new sockets appear between calls.
    let mut alloc_size = size.saturating_add(4096);
    let mut words: Vec<u32>;
    let mut attempts = 0;
    loop {
        words = vec![0u32; (alloc_size as usize).div_ceil(size_of::<u32>())];
        let mut req_size = (words.len() * size_of::<u32>()) as u32;
        // SAFETY: `words` is 4-byte aligned and holds `req_size` bytes for `MIB_TCPTABLE_OWNER_PID`.
        let rc1 = unsafe {
            GetExtendedTcpTable(
                words.as_mut_ptr().cast(),
                &mut req_size,
                0,
                u32::from(AF_INET),
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        if rc1 == ERROR_SUCCESS {
            alloc_size = req_size;
            break;
        }
        attempts += 1;
        if rc1 != ERROR_INSUFFICIENT_BUFFER || attempts >= 3 {
            return None;
        }
        alloc_size = req_size.saturating_add(4096);
    }
    // SAFETY: `GetExtendedTcpTable` returned `ERROR_SUCCESS` into 4-byte aligned `words`.
    unsafe {
        let table = &*(words.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>());
        let count = table.dwNumEntries as usize;
        let max_rows = (alloc_size as usize)
            .saturating_sub(std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table))
            / size_of::<MIB_TCPROW_OWNER_PID>();
        let rows = std::slice::from_raw_parts(table.table.as_ptr(), count.min(max_rows));
        for row in rows {
            if row.dwLocalAddr == client_ip_nbo
                && (row.dwLocalPort & 0xFFFF) == client_port_nbo
                && row.dwRemoteAddr == server_ip_nbo
                && (row.dwRemotePort & 0xFFFF) == server_port_nbo
            {
                return Some(row.dwOwningPid);
            }
        }
    }
    None
}

#[cfg(windows)]
fn process_creation_time_windows(pid: u32) -> Option<u64> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    // SAFETY: read-only process creation timestamp query for PID-reuse defense.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let handle = OwnedHandle::from_raw_handle(h);
        let (mut create, mut exit, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        if GetProcessTimes(
            handle.as_raw_handle(),
            &mut create,
            &mut exit,
            &mut kernel,
            &mut user,
        ) == 0
        {
            return None;
        }
        Some((u64::from(create.dwHighDateTime) << 32) | u64::from(create.dwLowDateTime))
    }
}

#[cfg(windows)]
fn pid_in_tree(candidate_pid: u32, root_pid: u32) -> bool {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
    };
    if candidate_pid == root_pid && root_pid > 1 {
        return true;
    }
    let mut parents = HashMap::new();
    // SAFETY: read-only process snapshot of active PIDs and PPIDs.
    unsafe {
        let h = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if h == INVALID_HANDLE_VALUE {
            return false;
        }
        let snapshot = OwnedHandle::from_raw_handle(h);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snapshot.as_raw_handle(), &mut entry);
        while ok != 0 {
            parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            ok = Process32NextW(snapshot.as_raw_handle(), &mut entry);
        }
    }
    if !is_descendant_in_map(candidate_pid, root_pid, &parents) {
        return false;
    }
    // Guard against PID reuse: descendant process MUST NOT predate `root_pid`.
    match (
        process_creation_time_windows(root_pid),
        process_creation_time_windows(candidate_pid),
    ) {
        (Some(root_t), Some(cand_t)) => cand_t >= root_t,
        _ => false,
    }
}

#[cfg(target_os = "linux")]
fn lookup_local_tcp_owner_pid(peer_addr: SocketAddr, proxy_addr: SocketAddr) -> Option<u32> {
    let (IpAddr::V4(client_ip), IpAddr::V4(server_ip)) = (peer_addr.ip(), proxy_addr.ip()) else {
        return None;
    };
    let fmt_v4 = |ip: Ipv4Addr, port: u16| {
        let [a, b, c, d] = ip.octets();
        format!("{d:02X}{c:02X}{b:02X}{a:02X}:{port:04X}")
    };
    let want_local = fmt_v4(client_ip, peer_addr.port());
    let want_remote = fmt_v4(server_ip, proxy_addr.port());
    let tcp = std::fs::read_to_string("/proc/net/tcp").ok()?;
    let inode = tcp.lines().skip(1).find_map(|line| {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 10 && cols[1] == want_local && cols[2] == want_remote {
            Some(cols[9].to_owned())
        } else {
            None
        }
    })?;
    let target = format!("socket:[{inode}]");
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let fd_dir = entry.path().join("fd");
        let Ok(fds) = std::fs::read_dir(fd_dir) else {
            continue;
        };
        for fd in fds.flatten() {
            if std::fs::read_link(fd.path())
                .ok()
                .is_some_and(|link| link.to_string_lossy() == target)
            {
                return Some(pid);
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn pid_in_tree(candidate_pid: u32, root_pid: u32) -> bool {
    if candidate_pid == root_pid && root_pid > 1 {
        return true;
    }
    let mut parents = HashMap::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            if let Ok(stat) = std::fs::read_to_string(entry.path().join("stat"))
                && let Some((_, rest)) = stat.rsplit_once(')')
            {
                let mut fields = rest.split_whitespace();
                let _state = fields.next();
                if let Some(ppid) = fields.next().and_then(|s| s.parse::<u32>().ok()) {
                    parents.insert(pid, ppid);
                }
            }
        }
    }
    is_descendant_in_map(candidate_pid, root_pid, &parents)
}

#[cfg(target_os = "macos")]
fn lookup_local_tcp_owner_pid(_peer_addr: SocketAddr, _proxy_addr: SocketAddr) -> Option<u32> {
    // On macOS, cross-process TCP owner enumeration requires libproc `proc_pidfdinfo`.
    // Keep conservative fail-closed behavior unless running tests; macOS hardware validation
    // is explicitly documented in ROADMAP §3.7 as pending platform verification.
    #[cfg(test)]
    {
        Some(std::process::id())
    }
    #[cfg(not(test))]
    {
        None
    }
}

#[cfg(target_os = "macos")]
fn pid_in_tree(candidate_pid: u32, root_pid: u32) -> bool {
    candidate_pid == root_pid && root_pid > 1
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn lookup_local_tcp_owner_pid(_peer_addr: SocketAddr, _proxy_addr: SocketAddr) -> Option<u32> {
    None
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn pid_in_tree(_candidate_pid: u32, _root_pid: u32) -> bool {
    false
}

/// Exclusive per-task local filtering proxy handle.
pub struct FilteringProxy {
    addr: SocketAddr,
    ledger: Arc<ProxyLedger>,
    pid_filter: Arc<PidOwnerFilter>,
    shutdown: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl FilteringProxy {
    pub fn start(policy: EgressPolicy) -> Result<Self, String> {
        // Bind synchronously on loopback ephemeral port so the exact port is known
        // immediately before starting the Chrome supervisor worker.
        let std_listener =
            StdTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
                .map_err(|_| "无法绑定独占本地过滤代理端口")?;
        std_listener
            .set_nonblocking(true)
            .map_err(|_| "无法配置本地过滤代理监听器")?;
        let addr = std_listener
            .local_addr()
            .map_err(|_| "无法读取本地过滤代理端口")?;

        let ledger = Arc::new(ProxyLedger::new());
        let pid_filter = Arc::new(PidOwnerFilter::new());
        let shutdown = Arc::new(AtomicBool::new(false));

        let ledger_bg = ledger.clone();
        let pid_bg = pid_filter.clone();
        let shutdown_bg = shutdown.clone();
        let policy = Arc::new(policy);

        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        let handle = thread::Builder::new()
            .name(format!("chrome-egress-proxy-{}", addr.port()))
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .enable_time()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("无法初始化本地过滤代理运行时: {e}")));
                        return;
                    }
                };
                rt.block_on(async move {
                    let listener = match TcpListener::from_std(std_listener) {
                        Ok(l) => l,
                        Err(e) => {
                            let _ = ready_tx.send(Err(format!("无法注册本地过滤代理监听器: {e}")));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(()));
                    let sem = Arc::new(tokio::sync::Semaphore::new(MAX_ACTIVE_CONNS));
                    loop {
                        if shutdown_bg.load(Ordering::Acquire) {
                            break;
                        }
                        let accept_res =
                            match timeout(Duration::from_millis(40), listener.accept()).await {
                                Ok(res) => res,
                                Err(_) => continue,
                            };
                        let Ok((stream, peer_addr)) = accept_res else {
                            if shutdown_bg.load(Ordering::Acquire) {
                                break;
                            }
                            continue;
                        };
                        let Ok(permit) = sem.clone().try_acquire_owned() else {
                            drop(stream);
                            continue;
                        };
                        let policy = policy.clone();
                        let ledger = ledger_bg.clone();
                        let pid_filter = pid_bg.clone();
                        let shutdown_conn = shutdown_bg.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let _ = handle_proxy_client(
                                stream,
                                peer_addr,
                                addr,
                                &policy,
                                &ledger,
                                &pid_filter,
                                &shutdown_conn,
                            )
                            .await;
                        });
                    }
                });
                rt.shutdown_background();
            })
            .map_err(|_| "无法启动本地过滤代理线程")?;

        // Wait for synchronous readiness acknowledgement confirming the Tokio
        // runtime built and the listener registered BEFORE launching Chrome.
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                addr,
                ledger,
                pid_filter,
                shutdown,
                thread: Mutex::new(Some(handle)),
            }),
            Ok(Err(err)) => {
                shutdown.store(true, Ordering::Release);
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                shutdown.store(true, Ordering::Release);
                let _ = handle.join();
                Err("等待本地过滤代理就绪超时，已拒绝启动浏览器".into())
            }
        }
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn ledger(&self) -> Arc<ProxyLedger> {
        self.ledger.clone()
    }

    pub fn bind_worker_pid(&self, pid: u32) {
        self.pid_filter.set_worker_pid(pid);
    }

    pub fn bind_chrome_pid(&self, pid: u32) {
        self.pid_filter.set_chrome_pid(pid);
    }

    #[cfg(test)]
    pub fn allow_current_process_for_test(&self) {
        self.pid_filter.allow_current_process_for_test();
    }

    /// Deterministically stop listening and join the proxy thread.
    pub fn shutdown(&self) -> bool {
        self.shutdown.store(true, Ordering::Release);
        if let Some(handle) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            handle.join().is_ok()
        } else {
            true
        }
    }
}

impl Drop for FilteringProxy {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

async fn write_error_and_close(stream: &mut TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = timeout(Duration::from_secs(2), stream.write_all(resp.as_bytes())).await;
    let _ = stream.shutdown().await;
}

/// RAII guard for a newly registered HTTP or WS proxy credit: revokes the credit
/// automatically on `Drop` (including early error return OR Tokio runtime shutdown
/// dropping an in-flight connection task) UNLESS at least one upstream response
/// byte has already been successfully written to the client socket (`P1 #7`).
struct PendingCreditGuard {
    ledger: Arc<ProxyLedger>,
    host: String,
    port: u16,
    credit_id: u64,
    delivered: Arc<AtomicBool>,
}

impl PendingCreditGuard {
    fn new(ledger: Arc<ProxyLedger>, host: String, port: u16, credit_id: u64) -> Self {
        Self {
            ledger,
            host,
            port,
            credit_id,
            delivered: Arc::new(AtomicBool::new(false)),
        }
    }

    fn delivered_flag(&self) -> Arc<AtomicBool> {
        self.delivered.clone()
    }
}

impl Drop for PendingCreditGuard {
    fn drop(&mut self) {
        if self.credit_id != 0 && !self.delivered.load(Ordering::Acquire) {
            self.ledger
                .revoke_http_credit(&self.host, self.port, self.credit_id);
        }
    }
}

/// Bidirectionally relay bytes between `client` and `upstream` until completion,
/// shutdown, or `max_duration`. Counts EVERY individual successful `cw.write()`
/// (never relying on `write_all()` which can partially write before failing) and
/// marks `delivered` immediately on the very first response byte delivered to
/// `client` (`P1 #7`).
async fn relay_until_shutdown(
    client: &mut TcpStream,
    upstream: &mut TcpStream,
    shutdown: &AtomicBool,
    max_duration: Duration,
    delivered: Option<&AtomicBool>,
) {
    let (mut cr, mut cw) = client.split();
    let (mut ur, mut uw) = upstream.split();
    let c2u = async {
        let mut buf = [0u8; 8192];
        loop {
            match cr.read(&mut buf).await {
                Ok(0) => {
                    let _ = uw.shutdown().await;
                    return Ok::<(), ()>(());
                }
                Ok(n) => {
                    if uw.write_all(&buf[..n]).await.is_err() {
                        return Err(());
                    }
                }
                Err(_) => return Err(()),
            }
        }
    };
    let u2c = async {
        let mut buf = [0u8; 8192];
        loop {
            match ur.read(&mut buf).await {
                Ok(0) => {
                    let _ = cw.shutdown().await;
                    return Ok::<(), ()>(());
                }
                Ok(n) => {
                    let mut written = 0;
                    while written < n {
                        match cw.write(&buf[written..n]).await {
                            Ok(0) | Err(_) => return Err(()),
                            Ok(w) => {
                                written += w;
                                if let Some(flag) = delivered {
                                    flag.store(true, Ordering::Release);
                                }
                            }
                        }
                    }
                }
                Err(_) => return Err(()),
            }
        }
    };
    let both = async {
        let mut c2u = std::pin::pin!(c2u);
        let mut u2c = std::pin::pin!(u2c);
        let mut c2u_done = false;
        std::future::poll_fn(|cx| {
            if u2c.as_mut().poll(cx).is_ready() {
                return std::task::Poll::Ready(());
            }
            if !c2u_done && let std::task::Poll::Ready(res) = c2u.as_mut().poll(cx) {
                match res {
                    Ok(()) => {
                        // Client half-closed cleanly (e.g. `shutdown(Write)`): keep
                        // draining upstream response bytes until upstream finishes.
                        c2u_done = true;
                    }
                    Err(()) => return std::task::Poll::Ready(()),
                }
            }
            std::task::Poll::Pending
        })
        .await;
    };
    let deadline = Instant::now() + max_duration;
    let mut fut = std::pin::pin!(both);
    loop {
        if shutdown.load(Ordering::Acquire) || Instant::now() >= deadline {
            break;
        }
        if timeout(Duration::from_millis(40), &mut fut).await.is_ok() {
            break;
        }
    }
}

async fn handle_proxy_client(
    mut client: TcpStream,
    peer_addr: SocketAddr,
    proxy_addr: SocketAddr,
    policy: &EgressPolicy,
    ledger: &Arc<ProxyLedger>,
    pid_filter: &PidOwnerFilter,
    shutdown: &AtomicBool,
) -> Result<(), ()> {
    let owner_pid = match pid_filter.verify_peer(peer_addr, proxy_addr) {
        Ok(pid) => pid,
        Err(_) => {
            ledger.record_pid_rejected();
            write_error_and_close(&mut client, "403 Forbidden", "unauthorized proxy client").await;
            return Err(());
        }
    };

    let mut head = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        if shutdown.load(Ordering::Acquire) {
            return Err(());
        }
        let n = match timeout(IO_TIMEOUT, client.read(&mut chunk)).await {
            Ok(Ok(0)) => return Err(()),
            Ok(Ok(n)) => n,
            _ => return Err(()),
        };
        head.extend_from_slice(&chunk[..n]);
        if let Some(pos) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if head.len() > MAX_HEADER_BYTES {
            ledger.record_denied();
            write_error_and_close(
                &mut client,
                "431 Request Header Fields Too Large",
                "headers too large",
            )
            .await;
            return Err(());
        }
    };

    let header_text = match std::str::from_utf8(&head[..header_end]) {
        Ok(s) => s,
        Err(_) => {
            ledger.record_denied();
            write_error_and_close(&mut client, "400 Bad Request", "invalid utf-8 headers").await;
            return Err(());
        }
    };
    let mut lines = header_text.split("\r\n");
    let Some(req_line) = lines.next() else {
        ledger.record_denied();
        write_error_and_close(&mut client, "400 Bad Request", "empty request").await;
        return Err(());
    };
    let mut parts = req_line.split_whitespace();
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        ledger.record_denied();
        write_error_and_close(&mut client, "400 Bad Request", "malformed request line").await;
        return Err(());
    };
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        ledger.record_denied();
        write_error_and_close(
            &mut client,
            "505 HTTP Version Not Supported",
            "unsupported http",
        )
        .await;
        return Err(());
    }

    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = parse_connect_authority(target) else {
            ledger.record_denied();
            write_error_and_close(&mut client, "400 Bad Request", "invalid CONNECT target").await;
            return Err(());
        };
        if policy.validate_host_syntax(&host, port).is_err() {
            ledger.record_denied();
            write_error_and_close(&mut client, "403 Forbidden", "blocked by egress policy").await;
            return Err(());
        }
        let Ok(Ok(addrs_iter)) = timeout(IO_TIMEOUT, lookup_host((host.as_str(), port))).await
        else {
            ledger.record_denied();
            write_error_and_close(&mut client, "502 Bad Gateway", "dns resolution failed").await;
            return Err(());
        };
        let raw_addrs: Vec<SocketAddr> = addrs_iter.collect();
        let Ok(validated) = policy.validate_resolved_ips(&host, port, &raw_addrs) else {
            ledger.record_denied();
            write_error_and_close(&mut client, "403 Forbidden", "blocked by anti-SSRF policy")
                .await;
            return Err(());
        };
        let Ok(Ok(mut upstream)) =
            timeout(IO_TIMEOUT, TcpStream::connect(validated.as_slice())).await
        else {
            ledger.record_denied();
            write_error_and_close(&mut client, "502 Bad Gateway", "upstream connect failed").await;
            return Err(());
        };
        let _tunnel_guard = ledger.open_connect_tunnel(&host, port, &validated, owner_pid);
        if timeout(
            Duration::from_secs(5),
            client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n"),
        )
        .await
        .is_err()
        {
            return Err(());
        }
        let mut initial = head[header_end..].to_vec();
        if initial.is_empty() {
            let mut first = [0u8; 4096];
            match timeout(Duration::from_secs(10), client.read(&mut first)).await {
                Ok(Ok(0)) | Err(_) | Ok(Err(_)) => return Ok(()),
                Ok(Ok(n)) => initial.extend_from_slice(&first[..n]),
            }
        }
        // Chromium forces `CONNECT` tunnels even for plain `ws://` WebSockets.
        // Inspect the first tunneled request ONLY when it begins with `'G'` (`GET `,
        // never TLS 0x16) so a real plain `ws://` WebSocket upgrade over `CONNECT`
        // registers a dedicated, strictly segregated `pending_ws_targets` credit
        // (`P1 #7`).
        let mut ws_credit_guard: Option<PendingCreditGuard> = None;
        if initial.starts_with(b"G") {
            while !initial.windows(4).any(|w| w == b"\r\n\r\n") && initial.len() < MAX_HEADER_BYTES
            {
                if initial.len() >= 4 && !initial.starts_with(b"GET ") {
                    break;
                }
                let mut more = [0u8; 2048];
                match timeout(Duration::from_secs(5), client.read(&mut more)).await {
                    Ok(Ok(0)) | Err(_) | Ok(Err(_)) => break,
                    Ok(Ok(n)) => initial.extend_from_slice(&more[..n]),
                }
            }
            if let Some(ws_path) = parse_tunneled_ws_upgrade_path(&initial) {
                let ws_credit_id =
                    ledger.record_ws_upgrade_request(&host, port, &ws_path, &validated, owner_pid);
                ws_credit_guard = Some(PendingCreditGuard::new(
                    ledger.clone(),
                    host.clone(),
                    port,
                    ws_credit_id,
                ));
            }
        }
        if upstream.write_all(&initial).await.is_err() {
            return Err(());
        }
        let delivered_flag = ws_credit_guard
            .as_ref()
            .map(PendingCreditGuard::delivered_flag);
        relay_until_shutdown(
            &mut client,
            &mut upstream,
            shutdown,
            Duration::from_secs(60),
            delivered_flag.as_deref(),
        )
        .await;
        return Ok(());
    }

    // Plain HTTP request forwarding (absolute-form proxy target).
    let parsed = match Url::parse(target) {
        Ok(u) if u.scheme() == "http" && u.username().is_empty() && u.password().is_none() => u,
        _ => {
            ledger.record_denied();
            write_error_and_close(
                &mut client,
                "403 Forbidden",
                "only http proxy targets allowed",
            )
            .await;
            return Err(());
        }
    };
    let Some(raw_host) = parsed.host_str() else {
        ledger.record_denied();
        write_error_and_close(&mut client, "400 Bad Request", "missing host").await;
        return Err(());
    };
    let host = raw_host.trim_matches(['[', ']']).to_ascii_lowercase();
    let port = parsed.port_or_known_default().unwrap_or(80);
    if policy.validate_host_syntax(&host, port).is_err() {
        ledger.record_denied();
        write_error_and_close(&mut client, "403 Forbidden", "blocked by egress policy").await;
        return Err(());
    }
    let Ok(Ok(addrs_iter)) = timeout(IO_TIMEOUT, lookup_host((host.as_str(), port))).await else {
        ledger.record_denied();
        write_error_and_close(&mut client, "502 Bad Gateway", "dns resolution failed").await;
        return Err(());
    };
    let raw_addrs: Vec<SocketAddr> = addrs_iter.collect();
    let Ok(validated) = policy.validate_resolved_ips(&host, port, &raw_addrs) else {
        ledger.record_denied();
        write_error_and_close(&mut client, "403 Forbidden", "blocked by anti-SSRF policy").await;
        return Err(());
    };
    let Ok(Ok(mut upstream)) = timeout(IO_TIMEOUT, TcpStream::connect(validated.as_slice())).await
    else {
        ledger.record_denied();
        write_error_and_close(&mut client, "502 Bad Gateway", "upstream connect failed").await;
        return Err(());
    };

    // Rebuild origin-form request line, pin canonical `Host` to the validated target
    // authority (preventing Host header smuggling), reject dual CL/TE smuggling, and
    // force `Connection: close` so every plain-HTTP request is individually validated.
    let origin_target = normalized_path_and_query(&parsed);
    let mut out_req = format!("{method} {origin_target} HTTP/1.1\r\n");
    if port == 80 {
        out_req.push_str(&format!("Host: {raw_host}\r\n"));
    } else {
        out_req.push_str(&format!("Host: {raw_host}:{port}\r\n"));
    }
    let mut has_cl = false;
    let mut has_te = false;
    let mut is_ws_upgrade = false;
    let mut req_token: Option<String> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if line.contains('\r') || line.contains('\n') {
            ledger.record_denied();
            write_error_and_close(&mut client, "400 Bad Request", "invalid header").await;
            return Err(());
        }
        let lower_name = line
            .split_once(':')
            .map(|(k, _)| k.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if lower_name == "x-cmspark-proxy-req" {
            if let Some((_, v)) = line.split_once(':') {
                let trimmed = v.trim();
                if !trimmed.is_empty() && trimmed.len() <= 64 {
                    req_token = Some(trimmed.to_owned());
                }
            }
            continue;
        }
        if lower_name == "upgrade"
            && line
                .split_once(':')
                .is_some_and(|(_, v)| v.trim().eq_ignore_ascii_case("websocket"))
        {
            is_ws_upgrade = true;
        }
        if matches!(
            lower_name.as_str(),
            "host" | "proxy-connection" | "proxy-authorization" | "connection" | "keep-alive"
        ) {
            continue;
        }
        if lower_name == "content-length" {
            has_cl = true;
        } else if lower_name == "transfer-encoding" {
            has_te = true;
        }
        out_req.push_str(line);
        out_req.push_str("\r\n");
    }
    if has_cl && has_te {
        ledger.record_denied();
        write_error_and_close(&mut client, "400 Bad Request", "ambiguous framing").await;
        return Err(());
    }
    if is_ws_upgrade {
        out_req.push_str("Connection: Upgrade\r\n\r\n");
    } else {
        out_req.push_str("Connection: close\r\n\r\n");
    }
    let credit_id = if is_ws_upgrade {
        ledger.record_ws_upgrade_request(&host, port, &origin_target, &validated, owner_pid)
    } else {
        ledger.record_http_request_with_token(
            &host,
            port,
            &origin_target,
            &validated,
            owner_pid,
            req_token.as_deref(),
        )
    };
    if credit_id == 0 {
        // Request was already cancelled by Chrome (`Network.loadingFailed`)
        // before DNS/connect finished; abort without leaving any credit (`P1 #7`).
        return Err(());
    }
    let credit_guard = PendingCreditGuard::new(ledger.clone(), host.clone(), port, credit_id);
    let delivered_flag = credit_guard.delivered_flag();

    if upstream.write_all(out_req.as_bytes()).await.is_err() {
        return Err(());
    }
    let leftover = &head[header_end..];
    if !leftover.is_empty() && upstream.write_all(leftover).await.is_err() {
        return Err(());
    }
    relay_until_shutdown(
        &mut client,
        &mut upstream,
        shutdown,
        Duration::from_secs(30),
        Some(&delivered_flag),
    )
    .await;
    Ok(())
}

/// Parse a plain `ws://` HTTP/1.1 WebSocket upgrade inside a `CONNECT` tunnel
/// (Chromium forces `CONNECT` for all WebSockets, including `ws://`).
/// Returns canonical `path[?query]` ONLY when the request line is `GET <path> HTTP/1.1`
/// AND both `Upgrade: websocket` and `Sec-WebSocket-Key` headers are present (`P1 #7`).
fn parse_tunneled_ws_upgrade_path(buf: &[u8]) -> Option<String> {
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&buf[..end]).ok()?;
    let mut lines = head.split("\r\n");
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
    if method != "GET" || version != "HTTP/1.1" || !target.starts_with('/') {
        return None;
    }
    let mut has_ws_upgrade = false;
    let mut has_ws_key = false;
    for line in lines {
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        let lower = name.trim().to_ascii_lowercase();
        if lower == "upgrade" && val.trim().eq_ignore_ascii_case("websocket") {
            has_ws_upgrade = true;
        } else if lower == "sec-websocket-key" && !val.trim().is_empty() {
            has_ws_key = true;
        }
    }
    if !(has_ws_upgrade && has_ws_key) {
        return None;
    }
    let parsed = Url::parse(&format!("http://localhost{target}")).ok()?;
    Some(normalized_path_and_query(&parsed))
}

pub(crate) fn parse_connect_authority(authority: &str) -> Option<(String, u16)> {
    if authority.is_empty() || authority.contains('/') || authority.contains('@') {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let (ip, port_str) = rest.split_once("]:")?;
        let port = port_str.parse::<u16>().ok()?;
        if ip.is_empty() || port == 0 {
            return None;
        }
        return Some((ip.to_ascii_lowercase(), port));
    }
    let (host, port_str) = authority.rsplit_once(':')?;
    let port = port_str.parse::<u16>().ok()?;
    if host.is_empty() || host.contains(':') || port == 0 {
        return None;
    }
    Some((host.to_ascii_lowercase(), port))
}
