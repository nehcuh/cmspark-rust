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
                if wait > POLL {
                    thread::sleep(POLL);
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                thread::sleep(wait);
                self.bytes = Rate::per_second(AUTHENTICATED_BYTES);
            }
            let cap = self.bytes.left.min(buf.len());
            let read = self.raw.read(&mut buf[..cap]);
            // The authenticated Windows socket is nonblocking in both
            // directions. Keep the same polling interval on an idle reader.
            #[cfg(windows)]
            if read
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock)
            {
                thread::sleep(POLL);
            }
            read?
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

fn permitted(req: &Request, port: u16, shared: &Shared) -> Option<String> {
    let extension = req
        .headers()
        .get("origin")?
        .to_str()
        .ok()?
        .strip_prefix("chrome-extension://")?;
    let one = |name: &str, want: &str| {
        let mut values = req.headers().get_all(name).iter();
        values.next().is_some_and(|v| v == want) && values.next().is_none()
    };
    (valid_extension(extension)
        && !shared.expired()
        && shared
            .enrollment_origin
            .as_deref()
            .is_none_or(|id| id == extension)
        && shared.extension.get().is_none_or(|pin| pin == extension)
        && req.uri() == "/"
        && one("host", &format!("127.0.0.1:{port}"))
        && one("origin", &format!("chrome-extension://{extension}")))
    .then(|| extension.to_owned())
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    #[serde(rename = "type")]
    kind: String,
    proof: String,
}

fn handshake_frame<T: serde::de::DeserializeOwned>(
    socket: &mut WebSocket<Stream>,
    deadline: Instant,
) -> Option<T> {
    while Instant::now() < deadline {
        match receive(socket)? {
            None => continue,
            Some(Message::Text(data)) => return serde_json::from_str(&data).ok(),
            Some(_) => return None,
        }
    }
    None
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
    let mut origin = None;
    let mut socket = accept_hdr_with_config(
        stream,
        |req: &Request, response: Response| {
            origin = permitted(req, port, shared);
            if origin.is_some() {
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
    let extension = origin?;
    let nonce = key::random::<16>().ok()?;
    send(
        &mut socket,
        json!({"type":"auth.challenge","native_auth":1,"nonce":nonce}),
    )?;
    socket.get_ref().raw.set_read_timeout(Some(POLL)).ok()?;
    let auth: Handshake = handshake_frame(&mut socket, deadline)?;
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
            extension, auth.client_nonce
        )
    };
    let original = shared.key.lock().unwrap().clone();
    let mac = hmac::Key::new(hmac::HMAC_SHA256, original.as_bytes());
    let verify = |role: &str, proof: &str| {
        if proof.len() != 64 {
            return None;
        }
        hmac::verify(&mac, transcript(role).as_bytes(), &hex::decode(proof).ok()?).ok()
    };
    verify("extension", &auth.proof)?;
    // First use is a two-sided commit. A client lost before it receives
    // our enrollment proof must not claim the only available identity.
    if shared.extension.get().is_none() {
        if shared.closed() || shared.expired() {
            return None;
        }
        let proof = hex::encode(hmac::sign(&mac, transcript("enroll").as_bytes()));
        send(
            &mut socket,
            json!({"type":"auth.enroll","proof":proof,"native_auth":1}),
        )?;
        let confirm: Confirmation = handshake_frame(&mut socket, deadline)?;
        if confirm.kind != "auth.confirm" {
            return None;
        }
        verify("confirm", &confirm.proof)?;
    }
    let proof = {
        let key = shared.key.lock().unwrap();
        if !Arc::ptr_eq(&key, &original) {
            return None;
        }
        let mut peers = shared.peers.lock().unwrap();
        if peers.values().filter(|p| p.authenticated).count() >= MAX_CLIENTS {
            return None;
        }
        let peer = peers.get_mut(&id)?;
        if shared.closed() || Instant::now() >= deadline {
            return None;
        }
        // A second extension may have completed a handshake after the HTTP
        // upgrade. Only a verified proof can pin an identity, exactly once.
        match shared.extension.get() {
            Some(pin) if *pin != extension => return None,
            Some(_) => {}
            None => {
                let (dir, expires) = shared.enrollment.as_ref()?;
                if Instant::now() >= *expires {
                    return None;
                }
                let mut replacing = shared.replacing.lock().ok()?;
                if let Some(previous) = replacing.as_ref()
                    && key::remembered(dir).ok()?.as_ref() != Some(previous)
                {
                    return None;
                }
                key::persist(dir, &extension, &key, replacing.is_some()).ok()?;
                *replacing = None;
                shared.extension.set(extension.clone()).ok()?;
            }
        }
        peer.authenticated = true;
        shared.auth_epoch.fetch_add(1, Ordering::Relaxed);
        hex::encode(hmac::sign(&mac, transcript("desktop").as_bytes()))
    };
    send(
        &mut socket,
        json!({"type":"auth.ok","protocol_version":1,"protocol_min":1,
        "protocol_max":1,"negotiated_protocol_version":1,"native_auth":1,"proof":proof,
        "chat_context_controls":1,"file_upload_parts":1,"browser_task_windows":1,"browser_handoff":1}),
    )?;
    socket.set_config(|config| {
        config.max_write_buffer_size = MAX_MSG + 128 * 1024;
        config.max_frame_size = Some(MAX_MSG);
        config.max_message_size = Some(MAX_MSG);
    });
    // A blocking Winsock send can time out after accepting a partial prefix.
    // There is no byte count on WSAETIMEDOUT, so retrying the original buffer
    // can inject a second frame header into the first one. After the bounded
    // handshake, use nonblocking sends with explicit partial byte counts.
    #[cfg(windows)]
    {
        let raw = &socket.get_ref().raw;
        raw.set_read_timeout(None).ok()?;
        raw.set_write_timeout(None).ok()?;
        raw.set_nonblocking(true).ok()?;
    }
    #[cfg(not(windows))]
    socket.get_ref().raw.set_write_timeout(Some(POLL)).ok()?;
    socket.get_mut().bytes = Rate::per_second(AUTHENTICATED_BYTES);
    // Mark peer UI-registered ONLY after `auth.ok` and socket setup succeed so a failed
    // post-auth setup never leaves an orphaned disconnect marker (`R18-P2-06`).
    {
        let mut peers = shared.peers.lock().unwrap();
        let peer = peers.get_mut(&id)?;
        peer.ui_registered = true;
    }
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

// Independent per-socket budget, including frames already sent to GPUI.
// Once it fills, pause socket reads. Still service writes and shutdown.
// One final frame can cross the soft limit, bounded by MAX_MSG.
const WINDOW: usize = 4 * 1024 * 1024;
#[derive(Default)]
struct Inbox {
    used: Arc<AtomicUsize>,
    waiting: std::collections::VecDeque<Update>,
}

impl Inbox {
    fn push(&mut self, id: u64, msg: Value, cost: usize) {
        let credit = Credit::reserve(&self.used, cost.max(WINDOW / 64));
        self.waiting.push_back(Update::Frame(id, msg, credit));
    }
    fn full(&self) -> bool {
        self.used.load(Ordering::Acquire) >= WINDOW
    }
    fn flush(&mut self, shared: &Shared) -> Option<()> {
        while let Some(update) = self.waiting.pop_front() {
            match shared.tx.try_send(Event::Host(update)) {
                Ok(()) => (),
                Err(async_channel::TrySendError::Full(Event::Host(update))) => {
                    self.waiting.push_front(update);
                    break;
                }
                _ => return None,
            }
        }
        Some(())
    }
}

// Count structure only outside JSON strings. Escaped quotes and backslashes
// must not turn CSV punctuation or pasted source into array/object delimiters.
fn frame_cost(data: &str) -> Option<usize> {
    if data.len() > SOFT_LIMIT {
        return None;
    }
    let mut nodes = 0;
    let mut quoted = false;
    let mut iter = data.bytes();
    while let Some(b) = iter.next() {
        match b {
            b'\\' if quoted => {
                iter.next()?;
            }
            b'"' => quoted = !quoted,
            b',' | b'[' | b'{' if !quoted => {
                nodes += 1;
                if nodes > 32 * 1024 {
                    return None;
                }
            }
            _ => (),
        }
    }
    Some(data.len() + nodes * 64)
}

// Tungstenite retains an incompletely written frame. Only flush the stored
// suffix after a temporary timeout. Resending the frame could duplicate it.
fn written(result: tungstenite::Result<()>) -> Option<bool> {
    match result {
        Ok(()) => Some(true),
        #[cfg(windows)]
        Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::TimedOut => None,
        Err(tungstenite::Error::Io(e))
            if matches!(
                e.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) =>
        {
            Some(false)
        }
        _ => None,
    }
}

fn dispatch(outbox: &mut Outbox, inbox: &mut Inbox, id: u64, data: &str) -> Option<()> {
    let cost = frame_cost(data)?;
    let mut value: Value = serde_json::from_str(data).ok()?;
    let fields = value.as_object_mut()?;
    match fields.get("type")?.as_str()? {
        "system.ping" => {
            let mut pong = json!({"type":"system.pong"});
            if let Some(correlation) = fields.remove("id") {
                if !correlation.as_str().is_some_and(|id| id.len() <= 256)
                    && !correlation.is_number()
                {
                    return None;
                }
                // Capability discovery only, never recording permission.
                if correlation
                    .as_str()
                    .is_some_and(|id| id.len() <= 200 && id.starts_with("meeting-pcm-"))
                {
                    pong["meeting_pcm_contract"] = json!(1);
                }
                pong["id"] = correlation;
            }
            outbox.pong = Some(Message::text(pong.to_string()));
        }
        kind if kind.is_empty() || kind.len() > 128 || kind.starts_with("auth.") => return None,
        _ => {
            fields.remove("__cmspark_surface");
            inbox.push(id, value, cost);
        }
    }
    Some(())
}

// There can be only one incomplete WebSocket frame. Its bytes stay
// charged to the peer until flush completes. A heartbeat, an automatic
// protocol Pong and a JSON system.pong must all respect the same boundary.
struct Outbox {
    writing: Option<Credit>,
    pong: Option<Message>,
    ping: Instant,
    waiting: bool,
}
impl Outbox {
    fn new() -> Self {
        Self {
            writing: None,
            pong: None,
            ping: Instant::now() + HEARTBEAT,
            waiting: false,
        }
    }
    fn deadline(&self) -> Instant {
        self.ping
            + if self.waiting {
                Duration::ZERO
            } else {
                HEARTBEAT
            }
    }
    fn progress(
        &mut self,
        socket: &mut WebSocket<impl Read + Write>,
        queue: &Receiver<Outbound>,
    ) -> Option<bool> {
        if Instant::now() >= self.deadline() {
            return None;
        }
        if !written(socket.flush())? {
            return Some(false);
        }
        drop(self.writing.take());
        if let Some(pong) = self.pong.take()
            && !written(socket.send(pong))?
        {
            return Some(false);
        }
        if Instant::now() >= self.ping {
            if self.waiting {
                return None;
            }
            self.waiting = true;
            self.ping = Instant::now() + HEARTBEAT;
            if !written(socket.send(Message::Ping(Default::default())))? {
                return Some(false);
            }
        }
        for Outbound { credit, frame } in queue.try_iter().take(32) {
            if !written(socket.send(Message::text(frame)))? {
                self.writing = Some(credit);
                return Some(false);
            }
        }
        Some(true)
    }
}

fn pump(
    socket: &mut WebSocket<Stream>,
    shared: &Shared,
    id: u64,
    queue: Receiver<Outbound>,
) -> Option<()> {
    let mut inbox = Inbox::default();
    inbox.waiting.push_back(Update::Connect {
        peer: id,
        surface: "panel",
        client_instance_id: uuid::Uuid::new_v4().to_string(),
    });
    let mut rate = Rate::per_second(256);
    let mut outbox = Outbox::new();
    while !shared.closed() && shared.peers.lock().unwrap().contains_key(&id) {
        inbox.flush(shared)?;
        socket.get_mut().deadline = outbox.deadline();
        let started = Instant::now();
        if !outbox.progress(socket, &queue)? {
            // Even a read may cause tungstenite to enqueue an automatic Pong.
            // Apply TCP backpressure until the writer has room again.
            thread::sleep(POLL.saturating_sub(started.elapsed()));
            continue;
        }
        if inbox.full() {
            thread::sleep(Duration::from_millis(3));
            continue;
        }
        let Some(msg) = receive(socket)? else {
            continue;
        };
        if !rate.allow(1) {
            return None;
        }
        match msg {
            Message::Pong(_) => outbox.waiting = false,
            Message::Ping(_) => (), // automatic reply is flushed at the next pump iteration
            Message::Text(data) => dispatch(&mut outbox, &mut inbox, id, &data)?,
            _ => return None,
        }
    }
    Some(())
}

// A full application queue delays the Connect notification. It must never
// discard an otherwise valid handshake or let its first Frame overtake it.
pub(super) fn serve(raw: TcpStream, shared: &Shared, id: u64, queue: Receiver<Outbound>) -> bool {
    let Some(mut socket) = authenticate(raw, shared, id) else {
        return false;
    };
    let _ = pump(&mut socket, shared, id, queue);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn winsock_timeout_has_no_reliable_byte_count_for_a_retry() {
        let send_error = |code| Err(tungstenite::Error::Io(io::Error::from_raw_os_error(code)));
        assert_eq!(written(send_error(10035)), Some(false)); // WSAEWOULDBLOCK
        assert_eq!(written(send_error(10060)), None); // WSAETIMEDOUT
    }

    #[test]
    fn only_the_pcm_capability_probe_advertises_the_queue_contract() {
        let mut outbox = Outbox::new();
        for (id, supports) in [
            ("meeting-pcm-fixture".to_owned(), true),
            ("other-meeting-pcm-fixture".to_owned(), false),
            (format!("meeting-pcm-{}", "a".repeat(200)), false),
        ] {
            let probe = json!({"type":"system.ping", "id":id});
            dispatch(&mut outbox, &mut Inbox::default(), 7, &probe.to_string()).unwrap();
            let pong = outbox.pong.take().unwrap();
            let reply: Value = serde_json::from_str(pong.to_text().unwrap()).unwrap();
            let mut expected = json!({"type":"system.pong", "id":id});
            if supports {
                expected["meeting_pcm_contract"] = json!(1);
            }
            assert_eq!(reply, expected);
        }
    }

    #[test]
    fn heartbeat_and_json_pong_wait_for_the_same_partial_frame() {
        use tungstenite::protocol::Role;
        struct Slow {
            room: usize,
            sent: Vec<u8>,
        }
        impl Read for Slow {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::WouldBlock.into())
            }
        }
        impl Write for Slow {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if self.room == 0 {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                let n = buf.len().min(self.room);
                self.sent.extend_from_slice(&buf[..n]);
                self.room -= n;
                Ok(n)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let config = WebSocketConfig::default()
            .write_buffer_size(0)
            .max_write_buffer_size(512);
        let mut socket = WebSocket::from_raw_socket(
            Slow {
                room: 1,
                sent: vec![],
            },
            Role::Server,
            Some(config),
        );
        let (tx, rx) = sync_channel(1);
        let pending = Arc::new(AtomicUsize::new(0));
        let history = "x".repeat(508); // 512 bytes including the frame header
        tx.send(Outbound {
            frame: history.clone(),
            credit: Credit::reserve(&pending, 508),
        })
        .unwrap();
        let mut outbox = Outbox::new();
        assert_eq!(outbox.progress(&mut socket, &rx), Some(false));
        outbox.ping = Instant::now();
        dispatch(
            &mut outbox,
            &mut Inbox::default(),
            1,
            r#"{"type":"system.ping","id":"waiting"}"#,
        )
        .unwrap();
        for _ in 0..4 {
            assert_eq!(outbox.progress(&mut socket, &rx), Some(false));
            assert!(outbox.pong.is_some() && !outbox.waiting);
            assert_eq!(pending.load(Ordering::Acquire), 508);
        }
        socket.get_mut().room = 4096;
        assert_eq!(outbox.progress(&mut socket, &rx), Some(true));
        assert_eq!(pending.load(Ordering::Acquire), 0);
        assert!(outbox.pong.is_none() && outbox.waiting);
        let mut reader = WebSocket::from_raw_socket(
            io::Cursor::new(socket.get_ref().sent.clone()),
            Role::Client,
            None,
        );
        assert_eq!(reader.read().unwrap(), Message::text(history));
        let frame: Value = serde_json::from_str(reader.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(frame, json!({"type":"system.pong","id":"waiting"}));
        assert_eq!(reader.read().unwrap(), Message::Ping(Default::default()));
        outbox.ping = Instant::now();
        assert_eq!(outbox.progress(&mut socket, &rx), None);
    }

    #[test]
    fn json_structure_guard_preserves_string_escapes_and_bounds_expansion() {
        let data = json!({"body":"\\\"{,[".repeat(40_000)}).to_string();
        assert!(frame_cost(&data).is_some());
        let bomb = format!("[{}0]", "0,".repeat(33_000));
        assert!(frame_cost(&bomb).is_none());
        let mut inbox = Inbox::default();
        for _ in 0..64 {
            inbox.push(1, Value::Null, 2);
        }
        assert!(inbox.full());
        inbox.waiting.clear();
        assert_eq!(inbox.used.load(Ordering::Acquire), 0);
    }
}
