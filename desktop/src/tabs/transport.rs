//! One authenticated WebSocket, one explicitly shared snapshot, at most one
//! proposal. Port and extension ID are included in both challenge responses.
//! Neither peer transmits the pairing secret.
use super::*;
use ring::hmac;
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    net::TcpStream,
};
use tungstenite::{
    Message, WebSocket, accept_hdr_with_config,
    handshake::server::{Request, Response},
    protocol::WebSocketConfig,
};

type Result<T> = std::result::Result<T, &'static str>;
const PATH: &str = "/cmspark/tab/v1";
const FRAME_LIMIT: usize = 32 * 1024;
const TOO_LARGE: &str = "分享数据超过 32 KiB，已清除。请重新连接后仅分享正文，或选择较短的页面。";

struct Stream<'a> {
    raw: TcpStream,
    deadline: Instant,
    stop: &'a AtomicBool,
}

impl Stream<'_> {
    fn check(&self) -> Result<()> {
        if self.stop.load(Ordering::Acquire) {
            Err(CLOSED)
        } else if Instant::now() >= self.deadline {
            Err(EXPIRED)
        } else {
            Ok(())
        }
    }
}
impl Read for Stream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check().map_err(|_| io::ErrorKind::ConnectionAborted)?;
        self.raw.read(buf)
    }
}
impl Write for Stream<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.check().map_err(|_| io::ErrorKind::ConnectionAborted)?;
        self.raw.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.raw.flush()
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
enum Frame {
    #[serde(rename = "auth")]
    Auth { nonce: String, proof: String },
    #[serde(rename = "share")]
    Share { page: Page },
    #[serde(rename = "too_large")]
    TooLarge {},
    #[serde(rename = "accept")]
    Accept { index: usize },
    #[serde(rename = "issued")]
    Issued { index: usize },
}

fn send(socket: &mut WebSocket<Stream<'_>>, message: Value) -> Result<()> {
    socket.get_ref().check()?;
    socket
        .send(Message::text(message.to_string()))
        .map_err(|_| CLOSED)
}

fn poll(socket: &mut WebSocket<Stream<'_>>) -> Result<Option<Frame>> {
    socket.get_ref().check()?;
    match socket.read() {
        Ok(Message::Text(data)) => serde_json::from_str(&data).map(Some).map_err(|_| CLOSED),
        Err(tungstenite::Error::Capacity(_)) => Err(TOO_LARGE),
        Err(tungstenite::Error::Io(e))
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            Ok(None)
        }
        _ => Err(CLOSED),
    }
}

fn next(socket: &mut WebSocket<Stream<'_>>) -> Result<Frame> {
    loop {
        if let Some(f) = poll(socket)? {
            return Ok(f);
        }
    }
}

// Reuse a verified pairing when present. For a standalone preview the single
// socket's extension origin must prove possession of this invitation below.
fn permitted(r: &Request, port: u16, pinned: Option<&str>) -> Option<String> {
    let id = r
        .headers()
        .get("origin")?
        .to_str()
        .ok()?
        .strip_prefix("chrome-extension://")?;
    let one = |name: &str, want: &str| {
        let mut values = r.headers().get_all(name).iter();
        values.next().is_some_and(|v| v == want) && values.next().is_none()
    };
    (crate::host::wire::valid_extension(id)
        && pinned.is_none_or(|expected| expected == id)
        && r.uri() == PATH
        && one("host", &format!("127.0.0.1:{port}"))
        && one("origin", &format!("chrome-extension://{id}")))
    .then(|| id.to_owned())
}

fn connect<'a>(
    listener: TcpListener,
    pinned: Option<&str>,
    key: &str,
    deadline: Instant,
    stop: &'a AtomicBool,
) -> Result<WebSocket<Stream<'a>>> {
    let port = listener.local_addr().map_err(|_| FAILED)?.port();
    listener.set_nonblocking(true).map_err(|_| FAILED)?;
    let raw = loop {
        if stop.load(Ordering::Acquire) {
            return Err(CLOSED);
        }
        if Instant::now() >= deadline {
            return Err(EXPIRED);
        }
        match listener.accept() {
            Ok((s, addr)) if addr.ip() == Ipv4Addr::LOCALHOST => break s,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(40))
            }
            _ => return Err(FAILED),
        }
    };
    drop(listener);
    // BSD sockets inherit O_NONBLOCK on accept. The WebSocket handshake
    // expects blocking I/O with timeouts even when HTTP bytes arrive later.
    raw.set_nonblocking(false).map_err(|_| FAILED)?;
    raw.set_read_timeout(Some(Duration::from_secs(1)))
        .map_err(|_| FAILED)?;
    raw.set_write_timeout(Some(Duration::from_millis(500)))
        .map_err(|_| FAILED)?;
    let stream = Stream {
        raw,
        deadline: deadline.min(Instant::now() + Duration::from_secs(5)),
        stop,
    };
    let mut origin_id = None;
    let mut socket = accept_hdr_with_config(
        stream,
        |req: &Request, response: Response| {
            if let Some(id) = permitted(req, port, pinned) {
                origin_id = Some(id);
                Ok(response)
            } else {
                Err(tungstenite::http::Response::builder()
                    .status(403)
                    .body(None)
                    .expect("valid status"))
            }
        },
        Some(
            WebSocketConfig::default()
                .max_frame_size(Some(FRAME_LIMIT))
                .max_message_size(Some(FRAME_LIMIT)),
        ),
    )
    .map_err(|_| FAILED)?;
    socket
        .get_ref()
        .raw
        .set_read_timeout(Some(Duration::from_millis(80)))
        .map_err(|_| FAILED)?;
    let extension = origin_id.ok_or(FAILED)?;
    let server = Uuid::new_v4().simple().to_string();
    send(&mut socket, json!({"op":"challenge","nonce":server}))?;
    let Frame::Auth { nonce, proof } = next(&mut socket)? else {
        return Err(FAILED);
    };
    let valid = |s: &str, n| s.len() == n && s.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'));
    if !valid(&nonce, 32) || !valid(&proof, 64) {
        return Err(FAILED);
    }
    let mac = hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes());
    let transcript =
        |role: &str| format!("CMspark/tab/v1|{role}|{port}|{extension}|{server}|{nonce}");
    hmac::verify(
        &mac,
        transcript("extension").as_bytes(),
        &hex::decode(proof).map_err(|_| FAILED)?,
    )
    .map_err(|_| FAILED)?;
    let proof = hmac::sign(&mac, transcript("desktop").as_bytes());
    send(
        &mut socket,
        json!({"op":"ready","proof":hex::encode(proof)}),
    )?;
    Ok(socket)
}

pub(super) fn serve(
    listener: TcpListener,
    pinned: Option<&str>,
    key: &str,
    deadline: Instant,
    stop: &AtomicBool,
    updates: &Sender<Update>,
    commands: &Receiver<usize>,
) -> Result<&'static str> {
    let mut socket = connect(listener, pinned, key, deadline, stop)?;
    updates.try_send(Update::Bound).map_err(|_| CLOSED)?;
    socket.get_mut().deadline = Instant::now() + READ_TIME;
    let page = match next(&mut socket)? {
        Frame::Share { page } => page,
        Frame::TooLarge {} => return Err(TOO_LARGE),
        _ => return Err(CLOSED),
    };
    if !page.valid() {
        return Err(CLOSED);
    }
    let count = page.links.len();
    socket.get_mut().deadline = Instant::now() + if count > 0 { ACT_TIME } else { READ_TIME };
    updates.try_send(Update::Read(page)).map_err(|_| CLOSED)?;
    let mut sent = None;
    let mut released = false;
    loop {
        if let Some(frame) = poll(&mut socket)? {
            match frame {
                // A trusted confirmation in Chrome is still contingent on the
                // desktop having a live, unexpired proposal at that instant.
                Frame::Accept { index } if sent == Some(index) && !released => {
                    released = true;
                    send(&mut socket, json!({"op":"release","index":index}))?;
                }
                Frame::Issued { index } if released && sent == Some(index) => {
                    return Ok("已向网页发出导航请求。请在 Chrome 核对结果，本次授权已结束。");
                }
                _ => return Err(CLOSED),
            }
        }
        if let Ok(index) = commands.try_recv() {
            if index >= count || sent.is_some() {
                return Err(CLOSED);
            }
            send(&mut socket, json!({"op":"propose","index":index}))?;
            sent = Some(index)
        }
    }
}
