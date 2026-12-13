use super::*;
use ring::hmac;
use serde::Deserialize;
use serde_json::json;
use std::{
    io::{self, Read, Write},
    sync::mpsc::Receiver,
};
use tungstenite::{
    Message, WebSocket, accept_hdr_with_config,
    handshake::server::{Request, Response},
    protocol::WebSocketConfig,
};

const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const HEARTBEAT: Duration = Duration::from_secs(30);
const HANDSHAKE_LIMIT: usize = 4096;
const SOFT_LIMIT: usize = MAX_MSG - 256 * 1024;
const AUTHENTICATED_BYTES: usize = 2 * MAX_MSG;

/// Even fragmented or deliberately trickled frames are subject to deadlines.
/// The small pre-auth budget includes the HTTP Upgrade request.
struct Stream {
    raw: TcpStream,
    deadline: Instant,
    bytes: Rate,
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        // The extension streams a 100 MiB batch as many 1 MiB frames.
        // Preserve the byte budget with TCP backpressure. Never grant the
        // unauthenticated HTTP upgrade / proof path an additional window.
        let n = if self.bytes.limit == AUTHENTICATED_BYTES {
            if self.bytes.left == 0 {
                let wait = Duration::from_secs(1).saturating_sub(self.bytes.since.elapsed());
                if Instant::now() + wait >= self.deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                thread::sleep(wait);
                self.bytes = Rate::per_second(AUTHENTICATED_BYTES);
            }
            let cap = self.bytes.left.min(buf.len());
            self.raw.read(&mut buf[..cap])?
        } else {
            self.raw.read(buf)?
        };
        if !self.bytes.allow(n) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(n)
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        self.raw.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.raw.flush()
    }
}

fn permitted(req: &Request, port: u16, extension: &str) -> bool {
    let one = |name: &str, want: &str| {
        let mut values = req.headers().get_all(name).iter();
        values.next().is_some_and(|v| v == want) && values.next().is_none()
    };
    req.uri() == "/"
        && one("host", &format!("127.0.0.1:{port}"))
        && one("origin", &format!("chrome-extension://{extension}"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Handshake {
    #[serde(rename = "type")]
    kind: String,
    protocol_version: u8,
    native_auth: u8,
    client_nonce: String,
    proof: String,
}

fn authenticate(raw: TcpStream, shared: &Shared, id: u64) -> Option<WebSocket<Stream>> {
    let port = raw.local_addr().ok()?.port();
    // BSD inherits the listener's O_NONBLOCK. Restore blocking I/O explicitly.
    raw.set_nonblocking(false).ok()?;
    raw.set_nodelay(true).ok()?;
    raw.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    raw.set_write_timeout(Some(Duration::from_millis(500)))
        .ok()?;
    let deadline = Instant::now() + AUTH_TIMEOUT;
    let stream = Stream {
        raw,
        deadline,
        bytes: Rate::per_second(16 * 1024),
    };
    let config = WebSocketConfig::default()
        .read_buffer_size(16 * 1024)
        .max_frame_size(Some(HANDSHAKE_LIMIT))
        .max_message_size(Some(HANDSHAKE_LIMIT));
    let mut socket = accept_hdr_with_config(
        stream,
        |req: &Request, response: Response| {
            if permitted(req, port, &shared.extension) {
                Ok(response)
            } else {
                Err(tungstenite::http::Response::builder()
                    .status(403)
                    .body(None)
                    .unwrap())
            }
        },
        Some(config),
    )
    .ok()?;
    let nonce = key::random::<16>().ok()?;
    send(
        &mut socket,
        json!({"type":"auth.challenge","native_auth":1,"nonce":nonce}),
    )?;
    socket.get_ref().raw.set_read_timeout(Some(POLL)).ok()?;
    let auth: Handshake = loop {
        if Instant::now() >= deadline {
            return None;
        }
        match receive(&mut socket)? {
            None => continue,
            Some(Message::Text(data)) => break serde_json::from_str(&data).ok()?,
            Some(_) => return None,
        }
    };
    if auth.kind != "auth.handshake"
        || auth.native_auth != 1
        || auth.protocol_version != 1
        || auth.client_nonce.len() != 32
        || auth.proof.len() != 64
        || !auth
            .client_nonce
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9'|b'a'..=b'f'))
    {
        return None;
    }
    // Bind independent, role-separated proofs to this socket's two fresh
    // nonces, actual port and pinned extension. Never accept legacy one-way
    // proof on a native endpoint, even when a peer omits the version.
    let transcript = |role: &str| {
        format!(
            "CMspark/ws/v1|{role}|{port}|{}|{nonce}|{}",
            shared.extension, auth.client_nonce
        )
    };
    let proof = {
        let key = shared.key.lock().unwrap();
        let mac = hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes());
        hmac::verify(
            &mac,
            transcript("extension").as_bytes(),
            &hex::decode(auth.proof).ok()?,
        )
        .ok()?;
        let mut peers = shared.peers.lock().unwrap();
        if peers.values().filter(|p| p.authenticated).count() >= MAX_CLIENTS {
            return None;
        }
        peers.get_mut(&id)?.authenticated = true;
        hex::encode(hmac::sign(&mac, transcript("desktop").as_bytes()))
    };
    send(
        &mut socket,
        json!({"type":"auth.ok","protocol_version":1,"protocol_min":1,
        "protocol_max":1,"negotiated_protocol_version":1,"native_auth":1,"proof":proof,
        "chat_context_controls":1,"file_upload_parts":1}),
    )?;
    socket.set_config(|config| {
        config.max_frame_size = Some(MAX_MSG);
        config.max_message_size = Some(MAX_MSG);
    });
    socket.get_mut().bytes = Rate::per_second(AUTHENTICATED_BYTES);
    Some(socket)
}

fn send(socket: &mut WebSocket<Stream>, msg: Value) -> Option<()> {
    socket.send(Message::text(msg.to_string())).ok()
}

fn receive(socket: &mut WebSocket<Stream>) -> Option<Option<Message>> {
    match socket.read() {
        Ok(msg) => Some(Some(msg)),
        Err(tungstenite::Error::Io(e))
            if matches!(
                e.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) =>
        {
            Some(None)
        }
        _ => None,
    }
}

fn dispatch(socket: &mut WebSocket<Stream>, shared: &Shared, id: u64, data: &str) -> Option<()> {
    // Bound queued large payloads as well as bytes per second. A compact
    // nested array must not expand into millions of serde_json::Values.
    if data.len() > SOFT_LIMIT
        || (data.len() > 32 * 1024
            && data
                .bytes()
                .filter(|b| matches!(b, b',' | b'[' | b'{'))
                .nth(32 * 1024)
                .is_some())
    {
        return None;
    }
    // Backpressure the authenticated reader before expanding large frames. The
    // window also receives model tokens; a burst is not a protocol violation.
    let until = Instant::now() + Duration::from_secs(2);
    let limit = if data.len() > 256 * 1024 { 4 } else { 64 };
    while shared.tx.len() >= limit {
        if shared.closed() || Instant::now() >= until {
            return None;
        }
        thread::sleep(Duration::from_millis(3));
    }
    let mut value: Value = serde_json::from_str(data).ok()?;
    let fields = value.as_object_mut()?;
    match fields.get("type")?.as_str()? {
        "system.ping" => {
            let mut pong = json!({"type":"system.pong"});
            if let Some(correlation) = fields.remove("id") {
                if !correlation.is_string() && !correlation.is_number() {
                    return None;
                }
                // Only the dedicated per-connection probe used by
                // createMeetingRuntimeChannel negotiates queue contract v1.
                // This is capability discovery, never recording permission.
                #[cfg(target_os = "macos")]
                if correlation
                    .as_str()
                    .is_some_and(|id| id.len() <= 200 && id.starts_with("meeting-pcm-"))
                {
                    pong["meeting_pcm_contract"] = json!(1);
                }
                pong["id"] = correlation;
            }
            send(socket, pong)
        }
        kind if kind.is_empty() || kind.len() > 128 || kind.starts_with("auth.") => None,
        _ => {
            fields.remove("__cmspark_surface");
            let mut frame = Event::Host(Update::Frame(id, value));
            loop {
                match shared.tx.try_send(frame) {
                    Ok(()) => return Some(()),
                    Err(async_channel::TrySendError::Full(f))
                        if !shared.closed() && Instant::now() < until =>
                    {
                        thread::sleep(Duration::from_millis(3));
                        frame = f;
                    }
                    _ => return None,
                }
            }
        }
    }
}

fn pump(
    socket: &mut WebSocket<Stream>,
    shared: &Shared,
    id: u64,
    queue: Receiver<String>,
    pending: &AtomicUsize,
) -> Option<()> {
    let mut ping = Instant::now() + HEARTBEAT;
    let mut waiting = false;
    let mut rate = Rate::per_second(256);
    while !shared.closed() {
        if Instant::now() >= ping {
            if waiting {
                return None;
            }
            socket.send(Message::Ping(Default::default())).ok()?;
            waiting = true;
            ping = Instant::now() + HEARTBEAT;
        }
        socket.get_mut().deadline = ping + if waiting { Duration::ZERO } else { HEARTBEAT };
        for frame in queue.try_iter().take(32) {
            let n = frame.len();
            socket.send(Message::text(frame)).ok()?;
            pending.fetch_sub(n, Ordering::Relaxed);
        }
        let Some(msg) = receive(socket)? else {
            continue;
        };
        if !rate.allow(1) {
            return None;
        }
        match msg {
            Message::Pong(_) => waiting = false,
            Message::Ping(_) => socket.flush().ok()?,
            Message::Text(data) => dispatch(socket, shared, id, &data)?,
            _ => return None,
        }
    }
    Some(())
}

/// Return true only when the UI has observed (or queued) a Connect event.
pub(super) fn serve(
    raw: TcpStream,
    shared: &Shared,
    id: u64,
    queue: Receiver<String>,
    pending: &AtomicUsize,
) -> bool {
    let Some(mut socket) = authenticate(raw, shared, id) else {
        return false;
    };
    let connected = shared.emit(Update::Connect {
        peer: id,
        surface: "panel",
        client_instance_id: uuid::Uuid::new_v4().to_string(),
    });
    if connected {
        let _ = pump(&mut socket, shared, id, queue, pending);
    }
    connected
}
