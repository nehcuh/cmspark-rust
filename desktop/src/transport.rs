//! Single-request transport for the two explicitly requested network features.
//! No global credentials, ambient proxies, automatic redirects or retry policy.
use http_body_util::Full;
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    client::conn::http1,
};
use hyper_util::rt::TokioIo;
use std::sync::Arc;
use std::{
    io::ErrorKind,
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpStream, lookup_host},
    runtime,
    time::timeout,
};
use tokio_rustls::{
    TlsConnector,
    rustls::{ClientConfig, RootCertStore, pki_types::ServerName},
};
pub(crate) const CONNECT: &str = "无法连接服务，请检查地址、网络和端口";
pub(crate) const NO_RESPONSE: &str = "服务未响应";
pub(crate) const HANDSHAKE: &str = "无法与服务建立 HTTP 连接";
pub(crate) const TLS: &str = "无法验证远程服务的 HTTPS 连接，请检查证书和域名";
const DNS: &str = "远程地址须解析到公网，请检查域名和网络";

// Keep only the failure stage and error kind. Resolver and TLS diagnostics
// can contain endpoint details that should never reach a user-facing notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConnectError {
    Resolve(ErrorKind),
    NonPublic,
    Tcp(ErrorKind),
    Tls(ErrorKind),
}

impl From<ConnectError> for String {
    fn from(error: ConnectError) -> Self {
        match error {
            ConnectError::Resolve(_) | ConnectError::NonPublic => DNS,
            ConnectError::Tcp(_) => CONNECT,
            ConnectError::Tls(_) => TLS,
        }
        .into()
    }
}

fn validate_addresses(addresses: &[SocketAddr]) -> Result<(), ConnectError> {
    if addresses.is_empty() {
        return Err(ConnectError::Resolve(ErrorKind::NotFound));
    }
    if addresses.iter().any(|a| !public_ip(a.ip())) {
        return Err(ConnectError::NonPublic);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DnsPolicy {
    Public,
    ApprovedModel,
    #[cfg(feature = "native-runtime")]
    AnonymousMcp,
    #[cfg(feature = "native-runtime")]
    FixedCatalog,
    #[cfg(feature = "native-runtime")]
    ResearchPage,
}

fn destinations(
    addresses: Vec<SocketAddr>,
    policy: DnsPolicy,
) -> Result<Vec<SocketAddr>, ConnectError> {
    if policy != DnsPolicy::Public && synthetic_answers(&addresses) {
        return Ok(addresses);
    }
    #[cfg(feature = "native-runtime")]
    if matches!(policy, DnsPolicy::FixedCatalog | DnsPolicy::ResearchPage)
        && addresses.iter().any(SocketAddr::is_ipv4)
    {
        // A local proxy may advertise both a synthetic A record and its
        // ::ffff:0:a.b.c.d translation. Only use the original A records.
        // Reject the whole set if any translation lacks an exact counterpart.
        let v4: Vec<_> = addresses
            .iter()
            .copied()
            .filter(SocketAddr::is_ipv4)
            .collect();
        if synthetic_answers(&v4)
            && addresses.iter().all(|addr| match addr {
                SocketAddr::V4(_) => true,
                SocketAddr::V6(v6) => {
                    let [0, 0, 0, 0, 0xffff, 0, hi, lo] = v6.ip().segments() else {
                        return false;
                    };
                    let ipv4 = std::net::Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo));
                    v6.scope_id() == 0
                        && v6.flowinfo() == 0
                        && v4.contains(&SocketAddr::new(ipv4.into(), v6.port()))
                }
            })
        {
            return Ok(v4);
        }
    }
    validate_addresses(&addresses)?;
    Ok(addresses)
}

#[derive(Clone)]
pub(crate) struct TlsTarget {
    host: String,
    port: u16,
    #[cfg(test)]
    pub fixture: Option<fixture::Peer>,
}
impl TlsTarget {
    pub fn new(host: String, port: u16) -> Self {
        Self {
            host,
            port,
            #[cfg(test)]
            fixture: None,
        }
    }
    pub(crate) async fn connect_approved_model(
        &self,
        proxy_compat: bool,
    ) -> Result<tokio_rustls::client::TlsStream<TcpStream>, ConnectError> {
        // Only the approved receiver may use a synthetic proxy route. Never
        // accept arbitrary private addresses, mixed answers or non-HTTPS ports.
        self.open(if proxy_compat {
            DnsPolicy::ApprovedModel
        } else {
            DnsPolicy::Public
        })
        .await
    }

    pub async fn connect(
        &self,
    ) -> Result<tokio_rustls::client::TlsStream<TcpStream>, ConnectError> {
        self.open(DnsPolicy::Public).await
    }

    // A research page is constructed only by the anonymous public search
    // client. Never expose a socket, caller headers, cookies or ambient proxies.
    // Defaults to strict public DNS (rejecting 198.18.0.0/15); proxy_compat is
    // strictly opt-in.
    #[cfg(feature = "native-runtime")]
    pub(crate) async fn research_get(
        &self,
        page: &crate::host::research::Page,
        proxy_compat: bool,
        check: impl FnOnce() -> Result<(), String>,
    ) -> Result<Response<Incoming>, String> {
        use hyper::header::{
            ACCEPT, ACCEPT_ENCODING, ACCEPT_LANGUAGE, CONNECTION, HOST, USER_AGENT,
        };
        if self.host != page.host() || self.port != 443 {
            return Err("来源与连接不匹配".into());
        }
        let request = Request::get(page.path())
            .header(HOST, self.host.as_str())
            .header(
                USER_AGENT,
                concat!("CMspark/", env!("CARGO_PKG_VERSION"), " (public search)"),
            )
            .header(ACCEPT, "text/html,application/xhtml+xml;q=0.9,*/*;q=0.1")
            .header(ACCEPT_ENCODING, "gzip, deflate")
            .header(ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9,en;q=0.8")
            .header(CONNECTION, "close")
            .body(Full::new(Bytes::new()))
            .map_err(|_| "网页地址无效")?;
        if request.uri().authority().is_some() || request.uri().scheme().is_some() {
            return Err("网页地址无效".into());
        }
        let policy = if proxy_compat {
            DnsPolicy::ResearchPage
        } else {
            DnsPolicy::Public
        };
        let socket = self.open(policy).await?;
        exchange(socket, request, check).await
    }

    // Only the two built-in anonymous MCP endpoints can opt into synthetic
    // DNS once the caller has approved an operation. Match the actual request
    // as well as the TLS authority. Registry entries cannot extend this set.
    #[cfg(feature = "native-runtime")]
    fn anonymous_builtin(&self, req: &Request<Full<Bytes>>) -> bool {
        use hyper::header::{AUTHORIZATION, COOKIE, HOST, PROXY_AUTHORIZATION};
        self.port == 443
            && matches!(req.method().as_str(), "POST" | "DELETE")
            && req.uri().authority().is_none()
            && req.uri().scheme().is_none()
            && req.uri().query().is_none()
            && matches!(
                (self.host.as_str(), req.uri().path()),
                ("learn.microsoft.com", "/api/mcp") | ("mcp.deepwiki.com", "/mcp")
            )
            && ![AUTHORIZATION, COOKIE, PROXY_AUTHORIZATION]
                .iter()
                .any(|k| req.headers().contains_key(k))
            && req
                .headers()
                .get_all(HOST)
                .iter()
                .map(|h| h.as_bytes())
                .eq([self.host.as_bytes()])
    }

    #[cfg(feature = "native-runtime")]
    pub(crate) async fn mcp_exchange(
        &self,
        request: Request<Full<Bytes>>,
        check: impl FnOnce() -> Result<(), String>,
    ) -> Result<Response<Incoming>, String> {
        let policy = if self.anonymous_builtin(&request) {
            DnsPolicy::AnonymousMcp
        } else {
            DnsPolicy::Public
        };
        let socket = self.open(policy).await?;
        exchange(socket, request, check).await
    }

    // Catalog traffic uses a distinct anonymous GET, never a general socket.
    #[cfg(feature = "native-runtime")]
    pub(crate) async fn catalog_get(
        &self,
        path: &str,
        plain: bool,
        check: impl FnOnce() -> Result<(), String>,
    ) -> Result<Response<Incoming>, String> {
        use hyper::header::{ACCEPT, CONNECTION, HOST, USER_AGENT};
        let request = Request::get(path)
            .header(HOST, self.host.as_str())
            .header(USER_AGENT, "CMspark-Native-Catalog")
            .header(
                ACCEPT,
                if plain {
                    "text/plain, application/json"
                } else {
                    "application/json"
                },
            )
            .header(CONNECTION, "close")
            .body(Full::new(Bytes::new()))
            .map_err(|_| "目录路径无效。")?;
        let uri = request.uri();
        if uri.authority().is_some() || uri.scheme().is_some() || !uri.path().starts_with('/') {
            return Err("目录路径无效。".into());
        }
        let policy = if self.fixed_catalog(uri.path()) {
            DnsPolicy::FixedCatalog
        } else {
            DnsPolicy::Public
        };
        let socket = self.open(policy).await?;
        exchange(socket, request, check).await
    }

    #[cfg(feature = "native-runtime")]
    fn fixed_catalog(&self, path: &str) -> bool {
        if self.port != 443 {
            return false;
        }
        match self.host.as_str() {
            "registry.modelcontextprotocol.io" => path == "/v0.1/servers",
            "skills.sh" => path == "/api/search",
            "raw.githubusercontent.com" => {
                path == format!(
                    "/{}/main/desktop/assets/catalog/v1.json",
                    crate::updates::REPOSITORY
                )
            }
            "api.github.com" => {
                let mut fields = path.split('/');
                let [
                    Some(""),
                    Some("repos"),
                    Some(owner),
                    Some(repo),
                    Some("git"),
                    Some(kind),
                    Some(id),
                    None,
                ] = std::array::from_fn(|_| fields.next())
                else {
                    return false;
                };
                !owner.is_empty()
                    && owner.len() <= 39
                    && owner
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    && !repo.is_empty()
                    && repo.len() <= 100
                    && !repo.starts_with('.')
                    && !repo.ends_with('.')
                    && repo
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                    && (kind == "trees" && id == "HEAD"
                        || kind == "blobs"
                            && id.len() == 40
                            && id.bytes().all(|b| b.is_ascii_hexdigit()))
            }
            _ => false,
        }
    }

    async fn open(
        &self,
        policy: DnsPolicy,
    ) -> Result<tokio_rustls::client::TlsStream<TcpStream>, ConnectError> {
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        #[cfg(test)]
        let (roots, addresses) = if let Some((socket, cert)) = &self.fixture {
            let mut roots = roots;
            roots
                .add(cert.clone())
                .map_err(|_| ConnectError::Tls(ErrorKind::InvalidData))?;
            (roots, vec![*socket])
        } else {
            (roots, self.resolve(policy).await?)
        };
        #[cfg(not(test))]
        let addresses = self.resolve(policy).await?;
        let key = ServerName::try_from(self.host.clone())
            .map_err(|_| ConnectError::Tls(ErrorKind::InvalidInput))?;
        let config = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        // Pin the validated DNS results. No second lookup in the TLS or HTTP stack.
        let socket = TcpStream::connect(addresses.as_slice())
            .await
            .map_err(|e| ConnectError::Tcp(e.kind()))?;
        TlsConnector::from(Arc::new(config))
            .connect(key, socket)
            .await
            .map_err(|e| ConnectError::Tls(e.kind()))
    }

    async fn resolve(&self, policy: DnsPolicy) -> Result<Vec<SocketAddr>, ConnectError> {
        let addresses: Vec<_> = lookup_host((self.host.as_str(), self.port))
            .await
            .map_err(|e| ConnectError::Resolve(e.kind()))?
            .collect();
        destinations(addresses, policy)
    }
}

fn synthetic_answers(addresses: &[SocketAddr]) -> bool {
    !addresses.is_empty()
        && addresses.iter().all(|addr| {
            matches!(addr.ip(), IpAddr::V4(ip) if matches!(ip.octets(), [198,18|19,_,_]))
                && addr.port() == 443
        })
}

// A single parser for user-approved HTTPS destinations. Callers can decide
// whether a trailing slash denotes a prefix or an exact resource.
pub(crate) fn https_destination(base: &str) -> Option<(TlsTarget, &str, &str)> {
    if base.len() > 2048 {
        return None;
    }
    let rest = base.strip_prefix("https://")?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (hostname, port) = match authority.split_once(':') {
        None => (authority, 443),
        Some((name, digits)) if digits.bytes().all(|b| b.is_ascii_digit()) => {
            (name, digits.parse::<u16>().ok()?)
        }
        _ => return None,
    };
    let host = hostname.to_ascii_lowercase();
    if port == 0
        || host.len() > 253
        || !host.contains('.')
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || !host
            .rsplit('.')
            .next()
            .is_some_and(|tld| tld.bytes().any(|b| b.is_ascii_alphabetic()))
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    // Give Host, DNS and TLS the same name. Never accept encoded separators,
    // userinfo, dot segments, query keys, fragments or a second authority.

    if rest.contains("//") {
        return None;
    }
    Some((TlsTarget::new(host, port), authority, clean_path(path)?))
}
pub(crate) fn clean_path(raw: &str) -> Option<&str> {
    let path = raw.strip_suffix('/').unwrap_or(raw);
    if raw.contains("//")
        || (!path.is_empty()
            && path.split('/').any(|part| {
                matches!(part, "" | "." | "..")
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
            }))
    {
        return None;
    }

    Some(path)
}

#[cfg(feature = "native-runtime")]
use crate::browser::ip::public_ip;
#[cfg(not(feature = "native-runtime"))]
#[path = "browser/ip.rs"]
mod ip;
#[cfg(not(feature = "native-runtime"))]
use ip::public_ip;

pub(crate) async fn exchange<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    socket: S,
    request: Request<Full<Bytes>>,
    check: impl FnOnce() -> Result<(), String>,
) -> Result<Response<Incoming>, String> {
    let (mut sender, connection) = http1::handshake(TokioIo::new(socket))
        .await
        .map_err(|_| HANDSHAKE)?;
    tokio::spawn(connection);
    check()?;
    sender
        .send_request(request)
        .await
        .map_err(|_| NO_RESPONSE.into())
}

// Keep the same future pinned across timeouts. Dropping this runtime on cancellation
// also drops the connection task, even before headers arrive or between SSE frames.
pub(crate) fn run<T>(
    check: impl Fn() -> Result<(), String>,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    check()?;
    if runtime::Handle::try_current().is_ok() {
        return Err("请从独立工作线程调用网络服务".into());
    }
    let runtime = runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|_| "无法启动网络服务连接")?;
    let result = runtime.block_on(async {
        let mut work = std::pin::pin!(work);
        loop {
            let result = timeout(Duration::from_millis(40), &mut work).await;
            check()?;
            if let Ok(result) = result {
                return result;
            }
        }
    });
    // DNS resolution may be waiting in a blocking OS resolver. Dropping the
    // connection future cancels all I/O. Do not delay cancellation on getaddrinfo.
    runtime.shutdown_background();
    result
}

#[cfg(all(test, feature = "native-runtime"))]
pub(crate) fn resolve_research_policy_for_test(
    addresses: Vec<SocketAddr>,
    proxy_compat: bool,
) -> Result<Vec<SocketAddr>, ConnectError> {
    destinations(
        addresses,
        if proxy_compat {
            DnsPolicy::ResearchPage
        } else {
            DnsPolicy::Public
        },
    )
}

#[cfg(test)]
pub(crate) mod fixture {
    use super::*;
    use rcgen::generate_simple_self_signed;
    use std::{
        net::{TcpListener, TcpStream},
        sync::Arc,
        thread,
    };
    use tokio_rustls::rustls::{
        ServerConfig, ServerConnection, StreamOwned,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    };
    pub type Peer = (SocketAddr, CertificateDer<'static>);
    pub type Server = StreamOwned<ServerConnection, TcpStream>;

    pub fn tls(
        cert_name: &str,
        respond: impl FnOnce(Server) + Send + 'static,
    ) -> (Peer, thread::JoinHandle<()>) {
        let mut once = Some(respond);
        tls_sequence(cert_name, 1, move |_, peer| once.take().unwrap()(peer))
    }

    pub fn tls_sequence(
        cert_name: &str,
        count: usize,
        mut respond: impl FnMut(usize, Server) + Send + 'static,
    ) -> (Peer, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let pair = generate_simple_self_signed(vec![cert_name.to_owned()]).unwrap();
        let cert = pair.cert.der().clone();
        let key = PrivatePkcs8KeyDer::from(pair.signing_key.serialize_der());
        let config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key.into())
            .unwrap();
        let peer = (listener.local_addr().unwrap(), cert);
        let server = thread::spawn(move || {
            let config = Arc::new(config);
            listener.set_nonblocking(true).unwrap();
            for i in 0..count {
                let start = std::time::Instant::now();
                let socket = loop {
                    if let Ok((s, _)) = listener.accept() {
                        break s;
                    }
                    assert!(
                        start.elapsed() < Duration::from_secs(5),
                        "missing TLS exchange"
                    );
                    thread::sleep(Duration::from_millis(1));
                };
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let connection = ServerConnection::new(config.clone()).unwrap();
                respond(i, StreamOwned::new(connection, socket));
            }
        });
        (peer, server)
    }

    #[test]
    fn approved_model_adds_only_pure_synthetic_https_answers() {
        let proxy = "198.18.1.100:443".parse().unwrap();
        let pool = vec![proxy, "198.19.2.11:443".parse().unwrap()];
        let policy = DnsPolicy::ApprovedModel;
        assert_eq!(
            destinations(pool.clone(), DnsPolicy::Public),
            Err(ConnectError::NonPublic)
        );
        assert_eq!(destinations(pool.clone(), policy), Ok(pool));
        assert!(destinations(vec![], policy).is_err());
        let public = "8.8.8.8:443".parse().unwrap();
        assert_eq!(destinations(vec![public], policy), Ok(vec![public]));
        assert_eq!(
            destinations(vec![proxy, public], policy),
            Err(ConnectError::NonPublic)
        );
        for address in [
            "127.0.0.1:443",
            "10.0.0.1:443",
            "[::1]:443",
            "198.18.1.100:8443",
            "[::ffff:0:c612:164]:443",
        ] {
            let denied = address.parse().unwrap();
            for answers in [vec![denied], vec![proxy, denied]] {
                assert_eq!(
                    destinations(answers, policy),
                    Err(ConnectError::NonPublic),
                    "{address}"
                );
            }
        }
    }

    #[cfg(feature = "native-runtime")]
    #[test]
    fn only_the_fixed_public_catalogs_can_use_exclusively_synthetic_dns_answers() {
        let registry = TlsTarget::new("registry.modelcontextprotocol.io".into(), 443);
        assert!(registry.fixed_catalog("/v0.1/servers"));
        assert!(!registry.fixed_catalog("/custom/v0.1/servers"));
        assert!(
            !TlsTarget::new("registry.modelcontextprotocol.io".into(), 8080)
                .fixed_catalog("/v0.1/servers")
        );
        assert!(
            !TlsTarget::new("registry.modelcontextprotocol.io.example.org".into(), 443)
                .fixed_catalog("/v0.1/servers")
        );
        let skills = TlsTarget::new("skills.sh".into(), 443);
        assert!(skills.fixed_catalog("/api/search"));
        assert!(!skills.fixed_catalog("/api/v1/search"));
        let github = TlsTarget::new("api.github.com".into(), 443);
        assert!(github.fixed_catalog("/repos/example/skills/git/trees/HEAD"));
        assert!(github.fixed_catalog(&format!("/repos/test/a/git/blobs/{}", "a".repeat(40))));
        for path in [
            "/repos/org/repo/git/trees/ref",
            "/user",
            "/repos/../repo/git/trees/HEAD",
            "/repos/a/%2e%2e/git/trees/HEAD",
            "/repos/a/../git/trees/HEAD",
            "/repos/a/b/git/blobs/notasha",
            "/repos/a/b/git/trees/HEAD/other",
        ] {
            assert!(!github.fixed_catalog(path), "{path}");
        }
        let proxy = "198.18.1.100:443".parse().unwrap();
        assert!(synthetic_answers(&[
            proxy,
            "198.19.2.11:443".parse().unwrap()
        ]));
        assert!(!synthetic_answers(&[]));
        assert_eq!(validate_addresses(&[proxy]), Err(ConnectError::NonPublic));
        for other in [
            "10.0.1.5:443",
            "8.8.8.8:443",
            "198.17.0.0:443",
            "198.20.0.0:443",
            "198.18.0.1:444",
            "127.0.0.1:443",
            "[::1]:443",
        ] {
            assert!(!synthetic_answers(&[proxy, other.parse().unwrap()]));
        }
    }

    #[test]
    #[cfg(feature = "native-runtime")]
    fn catalog_drops_only_matching_translations_and_never_dials_them() {
        let proxy = "198.18.1.166:443".parse().unwrap();
        let mirror = "[::ffff:0:c612:1a6]:443".parse().unwrap();
        let catalog = DnsPolicy::FixedCatalog;
        assert_eq!(destinations(vec![mirror, proxy], catalog), Ok(vec![proxy]));
        for policy in [DnsPolicy::AnonymousMcp, DnsPolicy::Public] {
            assert_eq!(
                destinations(vec![proxy, mirror], policy),
                Err(ConnectError::NonPublic)
            );
        }
        assert_eq!(
            destinations(vec![mirror], catalog),
            Err(ConnectError::NonPublic)
        );
        for extra in [
            "[::ffff:0:c612:1a7]:443",
            "[::ffff:0:c612:1a6]:8080",
            "[::ffff:198.18.1.166]:443",
            "[::1]:443",
            "127.0.0.1:443",
            "10.0.0.1:443",
            "8.8.8.8:443",
        ] {
            assert_eq!(
                destinations(vec![proxy, mirror, extra.parse().unwrap()], catalog),
                Err(ConnectError::NonPublic),
                "{extra}"
            );
        }
    }

    #[test]
    fn dns_distinguishes_missing_answers_and_rejects_mixed_reserved_addresses() {
        let public = "8.8.8.8:443".parse().unwrap();
        let public_v6 = "[2606:4700:4700::1111]:443".parse().unwrap();
        assert_eq!(validate_addresses(&[public, public_v6]), Ok(()));
        assert_eq!(
            validate_addresses(&[]),
            Err(ConnectError::Resolve(ErrorKind::NotFound))
        );
        for ip in [
            "198.18.0.0",
            "198.18.1.2",
            "198.19.255.255",
            "10.0.0.1",
            "::1",
        ] {
            let private = SocketAddr::new(ip.parse().unwrap(), 443);
            assert_eq!(validate_addresses(&[private]), Err(ConnectError::NonPublic));
            assert_eq!(
                validate_addresses(&[public, private, public_v6]),
                Err(ConnectError::NonPublic)
            );
        }
    }

    #[test]
    fn every_dns_result_must_be_public() {
        for ip in [
            "127.0.0.1",
            "10.0.0.2",
            "0.0.0.0",
            "224.1.1.1",
            "172.17.1.2",
            "100.64.0.1",
            "192.168.1.2",
            "169.254.169.254",
            "::ffff:10.2.3.4",
            "fc00::1",
            "fe80::2",
            "::",
            "::1",
            "2002:7f00:1::",
        ] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "2606:4700:4700::1111"] {
            assert!(public_ip(ip.parse().unwrap()));
        }
    }
}

#[cfg(all(test, feature = "native-runtime"))]
#[test]
fn anonymous_mcp_proxy_scope_cannot_be_extended_by_a_listing_or_a_credential() {
    use hyper::header::HOST;
    for (host, path) in [
        ("learn.microsoft.com", "/api/mcp"),
        ("mcp.deepwiki.com", "/mcp"),
    ] {
        let target = TlsTarget::new(host.to_owned(), 443);
        let request = || Request::post(path).header(HOST, host);
        let body = || Full::new(Bytes::new());
        let good = request().body(body()).unwrap();
        assert!(target.anonymous_builtin(&good));
        assert!(!TlsTarget::new(host.to_owned(), 8443).anonymous_builtin(&good));
        assert!(!TlsTarget::new(format!("{host}.example.org"), 443).anonymous_builtin(&good));
        for header in ["cookie", "authorization", "proxy-authorization", "host"] {
            assert!(
                !target.anonymous_builtin(
                    &request().header(header, "forbidden").body(body()).unwrap()
                )
            );
        }
        for uri in [
            format!("{path}?x=1"),
            format!("https://{host}{path}"),
            format!("{path}/extra"),
        ] {
            assert!(
                !target.anonymous_builtin(
                    &Request::post(uri).header(HOST, host).body(body()).unwrap()
                )
            );
        }
        assert!(
            !target.anonymous_builtin(
                &Request::post(path)
                    .header(HOST, "unrelated.example")
                    .body(body())
                    .unwrap()
            )
        );
        assert!(
            !target.anonymous_builtin(&Request::get(path).header(HOST, host).body(body()).unwrap())
        );
    }
}
