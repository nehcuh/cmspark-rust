//! Private loopback rendezvous. A new instance key is stored using the same
//! file policy as the desktop's other named secrets, under its own purpose.
//! Each connection carries exactly one authenticated request and one reply.
use super::*;
use crate::host::wire::key;
use ring::{
    aead,
    digest::{SHA256, digest},
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::Path,
    time::Instant,
};

const FILE: &str = "native-outbound-v1";
pub(super) const BUSY: &str = "本机服务繁忙，本次请求未提交。";
const PREFIX: &[u8] = b"cmspark-local-mcp-v1";
const OPEN: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(50);
const MAX_REPLY: usize = 2 * 1024 * 1024;
const TOKEN_BYTES: usize = 68;

fn timeout(method: &str) -> Duration {
    match method {
        "tools/call" => Duration::from_secs(120),
        "close" => Duration::from_secs(1),
        _ => Duration::from_secs(4),
    }
}

fn bytes() -> Result<[u8; 32]> {
    let mut data = [0u8; 32];
    SystemRandom::new().fill(&mut data).map_err(|_| OFFLINE)?;
    Ok(data)
}

// A stalled client must not keep the process alive by draining a few
// bytes at a time. The deadline covers the entire write, not each packet.
fn send(mut socket: &TcpStream, mut data: &[u8], stop: &AtomicBool) -> Result<()> {
    let until = Instant::now() + OPEN;
    socket.set_write_timeout(Some(POLL)).map_err(|_| OFFLINE)?;
    while !data.is_empty() {
        if stop.load(Ordering::Acquire) || Instant::now() >= until {
            return Err(OFFLINE.into());
        }
        match socket.write(data) {
            Ok(0) => return Err(OFFLINE.into()),
            Ok(n) => data = &data[n..],
            Err(e) if transient(&e) => (),
            Err(_) => return Err(OFFLINE.into()),
        }
    }
    Ok(())
}
fn transient(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

fn receive(
    mut socket: &TcpStream,
    mut buf: &mut [u8],
    until: Instant,
    stop: &AtomicBool,
) -> Result<()> {
    socket.set_read_timeout(Some(POLL)).map_err(|_| OFFLINE)?;
    while !buf.is_empty() {
        if stop.load(Ordering::Acquire) || Instant::now() >= until {
            return Err(OFFLINE.into());
        }
        match socket.read(buf) {
            Ok(0) => return Err(OFFLINE.into()),
            Ok(n) => buf = &mut buf[n..],
            Err(e) if transient(&e) => {}
            Err(_) => return Err(OFFLINE.into()),
        }
    }
    Ok(())
}

// Both nonces are needed: a stale listener cannot replay an old desktop
// greeting, and a captured request is not valid on a new connection.
// Independent derived keys are used for proof, request and reply.
struct Channel<'a> {
    socket: &'a TcpStream,
    secret: &'a hmac::Key,
    transcript: [u8; 64],
    stop: &'a AtomicBool,
}

impl<'a> Channel<'a> {
    fn open(
        socket: &'a TcpStream,
        secret: &'a hmac::Key,
        server: bool,
        stop: &'a AtomicBool,
    ) -> Result<Self> {
        let until = Instant::now() + OPEN;
        let mut transcript = [0u8; 64];
        if server {
            receive(socket, &mut transcript[..32], until, stop)?;
            transcript[32..].copy_from_slice(&bytes()?);
            send(socket, &transcript[32..], stop)?;
        } else {
            transcript[..32].copy_from_slice(&bytes()?);
            send(socket, &transcript[..32], stop)?;
            receive(socket, &mut transcript[32..], until, stop)?;
        }
        let channel = Self {
            socket,
            secret,
            transcript,
            stop,
        };
        let proof = channel.context(b"server-proof");
        if server {
            send(socket, hmac::sign(secret, &proof).as_ref(), stop)?;
        } else {
            let mut value = [0; 32];
            receive(socket, &mut value, until, stop)?;
            hmac::verify(secret, &proof, &value).map_err(|_| OFFLINE)?;
        }
        Ok(channel)
    }

    fn context(&self, purpose: &[u8]) -> Vec<u8> {
        [PREFIX, &self.transcript, purpose].concat()
    }

    fn cipher(&self, purpose: &[u8]) -> Result<aead::LessSafeKey> {
        let key = hmac::sign(self.secret, &self.context(purpose));
        let raw = aead::UnboundKey::new(&aead::AES_256_GCM, key.as_ref()).map_err(|_| OFFLINE)?;
        Ok(aead::LessSafeKey::new(raw))
    }

    fn write(&self, purpose: &[u8], mut data: Zeroizing<Vec<u8>>) -> Result<()> {
        // Exactly one message per purpose and fresh pair of 256-bit nonces.
        self.cipher(purpose)?
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key([0; 12]),
                aead::Aad::from(PREFIX),
                &mut *data,
            )
            .map_err(|_| OFFLINE)?;
        send(self.socket, &(data.len() as u32).to_be_bytes(), self.stop)?;
        send(self.socket, &data, self.stop)
    }

    fn read(&self, purpose: &[u8], cap: usize, until: Instant) -> Result<Zeroizing<Vec<u8>>> {
        let mut length = [0u8; 4];
        receive(self.socket, &mut length, until, self.stop)?;
        let length = u32::from_be_bytes(length) as usize;
        if !(16..=cap + 16).contains(&length) {
            return Err(OFFLINE.into());
        }
        let mut data = Zeroizing::new(vec![0; length]);
        receive(self.socket, &mut data, until, self.stop)?;
        let plain = self
            .cipher(purpose)?
            .open_in_place(
                aead::Nonce::assume_unique_for_key([0; 12]),
                aead::Aad::from(PREFIX),
                &mut data,
            )
            .map_err(|_| OFFLINE)?
            .len();
        data.truncate(plain);
        Ok(data)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    session: String,
    id: String,
    method: String,
    params: Value,
}

impl Client {
    pub(super) fn request(
        &self,
        method: &str,
        params: Value,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let record = key::read_named(&self.dir, FILE)
            .map_err(|_| OFFLINE)?
            .ok_or(OFFLINE)?;
        if record.len() != 34 {
            return Err(OFFLINE.into());
        }
        let port = u16::from_be_bytes([record[0], record[1]]);
        if port < 1024 {
            return Err(OFFLINE.into());
        }
        let secret = hmac::Key::new(hmac::HMAC_SHA256, &record[2..]);
        let socket =
            TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), OPEN)
                .map_err(|_| OFFLINE)?;
        let link = Channel::open(&socket, &secret, false, cancel)?;
        let envelope = Envelope {
            session: self.session.to_string(),
            id: Uuid::new_v4().to_string(),
            method: method.into(),
            params,
        };
        let mut payload = Zeroizing::new(Vec::with_capacity(MAX_LINE + 1024 + 16));
        payload.extend_from_slice(self.grant.as_bytes());
        serde_json::to_writer(&mut *payload, &envelope).map_err(|_| INVALID)?;
        if payload.len() > MAX_LINE + 1024 || cancel.load(Ordering::Acquire) {
            return Err(INVALID.into());
        }
        // Never retry on an ambiguous write, even if a new instance is up.
        let lost = if method == "tools/call" {
            UNKNOWN
        } else {
            OFFLINE
        };
        link.write(b"request", payload).map_err(|_| lost)?;
        let data = link
            .read(b"response", MAX_REPLY, Instant::now() + timeout(method))
            .map_err(|_| lost)?;
        serde_json::from_slice::<Result<Value>>(&data).map_err(|_| lost)?
    }
}

fn handle(
    socket: TcpStream,
    secret: &hmac::Key,
    tx: &async_channel::Sender<Event>,
    done: &AtomicBool,
) -> Result<()> {
    socket.set_nonblocking(false).map_err(|_| OFFLINE)?;
    let link = Channel::open(&socket, secret, true, done)?;
    let data = link.read(b"request", MAX_LINE + 1024, Instant::now() + OPEN)?;
    let (raw, command) = data.split_at_checked(TOKEN_BYTES).ok_or(INVALID)?;
    if !std::str::from_utf8(raw).is_ok_and(valid_grant) {
        return Err(INVALID.into());
    }
    let grant_hash = hex::encode(digest(&SHA256, raw));
    let frame: Envelope = serde_json::from_slice(command).map_err(|_| INVALID)?;
    drop(data);
    let session = Uuid::parse_str(&frame.session).map_err(|_| INVALID)?;
    if session.is_nil()
        || Uuid::parse_str(&frame.id).is_err()
        || !matches!(
            frame.method.as_str(),
            "status" | "close" | "tools/list" | "tools/call"
        )
        || !protocol::valid_params(&frame.method, &frame.params)
    {
        return Err(INVALID.into());
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let dispatch_gate: Arc<std::sync::Mutex<Option<Arc<std::sync::atomic::AtomicU8>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let cancel_atomic = {
        let cancel = cancel.clone();
        let dispatch_gate = dispatch_gate.clone();
        move || {
            cancel.store(true, Ordering::Release);
            if let Some(gate) = dispatch_gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                let _ = crate::host::try_expire_dispatch_gate(gate);
            }
        }
    };
    let expires = Instant::now() + timeout(&frame.method);
    let (reply, rx) = mpsc::sync_channel(1);
    let request = Request {
        grant_hash,
        session,
        id: frame.id,
        method: frame.method,
        params: frame.params,
        cancel: cancel.clone(),
        dispatch_gate,
        reply,
    };
    socket.set_nonblocking(true).map_err(|_| OFFLINE)?;
    let connected = || {
        !done.load(Ordering::Acquire)
            && Instant::now() < expires
            && socket
                .peek(&mut [0u8])
                .is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock)
    };
    if !connected() {
        return Err(OFFLINE.into());
    }
    // Only a failed enqueue guarantees that no browser action can have
    // taken place. Once sent, a lost receipt must remain ambiguous.
    let result = match tx.try_send(Event::Outbound(Box::new(request))) {
        Err(async_channel::TrySendError::Full(_)) => Err(BUSY.into()),
        Err(async_channel::TrySendError::Closed(_)) => Err(OFFLINE.into()),
        Ok(()) => loop {
            if !connected() {
                cancel_atomic();
                return Err(OFFLINE.into());
            }
            match rx.recv_timeout(POLL) {
                Ok(v) => break v,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(_) => return Err(OFFLINE.into()),
            }
        },
    };
    if !connected() {
        cancel_atomic();
        return Err(OFFLINE.into());
    }
    socket.set_nonblocking(false).map_err(|_| OFFLINE)?;
    let payload = Zeroizing::new(serde_json::to_vec(&result).map_err(|_| OFFLINE)?);
    if payload.len() > MAX_REPLY {
        return Err(OFFLINE.into());
    }
    link.write(b"response", payload)
}

pub(in crate::host::outbound) struct Server {
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
    dir: PathBuf,
    record: Zeroizing<Vec<u8>>,
}

impl Server {
    pub(in crate::host::outbound) fn start(
        dir: &Path,
        tx: async_channel::Sender<Event>,
    ) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| OFFLINE)?;
        #[cfg(target_os = "macos")]
        crate::host::listener::isolate(&listener).map_err(|_| OFFLINE)?;
        listener.set_nonblocking(true).map_err(|_| OFFLINE)?;
        let port = listener.local_addr().map_err(|_| OFFLINE)?.port();
        let mut record = Zeroizing::new(Vec::with_capacity(34));
        record.extend_from_slice(&port.to_be_bytes());
        record.extend_from_slice(&bytes()?);
        let secret = Arc::new(hmac::Key::new(hmac::HMAC_SHA256, &record[2..]));
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let worker = thread::Builder::new()
            .name("mcp-bridge".into())
            .spawn(move || {
                let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();
                while !done.load(Ordering::Acquire) {
                    workers.retain(|w| !w.is_finished());
                    match listener.accept() {
                        Ok((socket, peer)) if peer.ip().is_loopback() && workers.len() < 16 => {
                            let secret = secret.clone();
                            let tx = tx.clone();
                            let done = done.clone();
                            if let Ok(handle) = thread::Builder::new()
                                .name("mcp-request".into())
                                .spawn(move || {
                                    let _ = handle(socket, &secret, &tx, &done);
                                })
                            {
                                workers.push(handle);
                            }
                        }
                        _ => thread::park_timeout(Duration::from_millis(15)),
                    }
                }
                drop(listener);
                for worker in workers {
                    let _ = worker.join();
                }
            })
            .map_err(|_| OFFLINE)?;
        let server = Self {
            stop,
            worker: Some(worker),
            dir: dir.into(),
            record,
        };
        let exists = key::read_named(dir, FILE).map_err(|_| OFFLINE)?.is_some();
        key::save_named(dir, FILE, server.record.clone(), exists).map_err(|_| OFFLINE)?;
        Ok(server)
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
        if key::read_named(&self.dir, FILE).ok().flatten().as_ref() == Some(&self.record) {
            let _ = std::fs::remove_file(self.dir.join(FILE));
        }
    }
}
