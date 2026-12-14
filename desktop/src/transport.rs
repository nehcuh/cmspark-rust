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
const CONNECT: &str = "无法连接服务，请检查地址、网络和端口";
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
    pub async fn connect(
        &self,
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
            (roots, self.resolve().await?)
        };
        #[cfg(not(test))]
        let addresses = self.resolve().await?;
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

    async fn resolve(&self) -> Result<Vec<SocketAddr>, ConnectError> {
        let addresses: Vec<_> = lookup_host((self.host.as_str(), self.port))
            .await
            .map_err(|e| ConnectError::Resolve(e.kind()))?
            .collect();
        validate_addresses(&addresses)?;
        Ok(addresses)
    }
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

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && matches!(b, 18 | 19)))
        }
        IpAddr::V6(v6) => {
            let [a, b, ..] = v6.segments();
            // Accept globally routed unicast only. Exclude mapped, transition
            // and documentation prefixes rather than interpreting embedded IPs.
            (0x2000..0x4000).contains(&a)
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
                && a != 0x2002
                && a != 0x3fff
        }
    }
}

pub(crate) async fn exchange<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    socket: S,
    request: Request<Full<Bytes>>,
    check: impl FnOnce() -> Result<(), String>,
) -> Result<Response<Incoming>, String> {
    let (mut sender, connection) = http1::handshake(TokioIo::new(socket))
        .await
        .map_err(|_| "无法与服务建立 HTTP 连接")?;
    tokio::spawn(connection);
    check()?;
    sender
        .send_request(request)
        .await
        .map_err(|_| "服务未响应".into())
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
