//! One lifecycle owner per locked notebook. Uses the original daemon's
//! challenge format, with independent per-launch transport and key. Only
//! the normal GPUI quit path may stop jobs. Never signal a numeric PID.
use super::*;
use ring::hmac;
use std::{
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread,
};
use wire::key;
use zeroize::Zeroizing;

const FILE: &str = "native-control-v1";
const FAILED: &str = "后台服务不可用，或无法确认应用身份。";
const TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Status,
    Show,
    Stop,
}
impl Action {
    fn method(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Show => "show",
            Self::Stop => "stop",
        }
    }
}
pub(crate) struct Request {
    action: Action,
    deadline: std::time::Instant,
    reply: std::sync::mpsc::SyncSender<bool>,
}
impl Request {
    pub(crate) fn action(&self) -> Option<Action> {
        (std::time::Instant::now() < self.deadline).then_some(self.action)
    }
    pub(crate) fn answer(self, ok: bool) {
        let _ = self.reply.try_send(ok);
    }
}
fn dispatch(tx: &async_channel::Sender<Event>, action: Action, limit: Duration) -> Result<()> {
    let (reply, rx) = std::sync::mpsc::sync_channel(1);
    let deadline = std::time::Instant::now() + limit;
    let mut frame = Event::Control(Request {
        action,
        deadline,
        reply,
    });
    loop {
        if std::time::Instant::now() >= deadline {
            return Err(FAILED.into());
        }
        match tx.try_send(frame) {
            Ok(()) => break,
            Err(async_channel::TrySendError::Closed(_)) => return Err(FAILED.into()),
            Err(async_channel::TrySendError::Full(event)) => {
                frame = event;
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
    let wait = deadline.saturating_duration_since(std::time::Instant::now());
    if rx.recv_timeout(wait) == Ok(true) {
        Ok(())
    } else {
        Err(FAILED.into())
    }
}
pub(crate) struct Server {
    done: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
    dir: PathBuf,
    record: Zeroizing<Vec<u8>>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
        if key::read_named(&self.dir, FILE).ok().flatten().as_ref() == Some(&self.record) {
            let _ = std::fs::remove_file(self.dir.join(FILE));
        }
    }
}
fn signed(secret: &hmac::Key, kind: &str, pid: u32, nonce: &str) -> String {
    let data = format!("cmspark-control-v1:{kind}:{pid}:{nonce}");
    hex::encode(hmac::sign(secret, data.as_bytes()))
}
fn verify(proof: &Value, secret: &hmac::Key, kind: &str, pid: u32, nonce: &str) -> Result<()> {
    let value = proof.as_str().filter(|s| s.len() == 64).ok_or(FAILED)?;
    let data = format!("cmspark-control-v1:{kind}:{pid}:{nonce}");
    hmac::verify(
        secret,
        data.as_bytes(),
        &hex::decode(value).map_err(|_| FAILED)?,
    )
    .map_err(|_| FAILED.into())
}
fn read(socket: &TcpStream) -> Result<Value> {
    use std::io::Read;
    let deadline = std::time::Instant::now() + TIMEOUT;
    let mut reader = BufReader::new(socket).take(4097);
    let mut line = vec![];
    loop {
        let wait = deadline
            .checked_duration_since(std::time::Instant::now())
            .ok_or(FAILED)?;
        socket.set_read_timeout(Some(wait)).map_err(|_| FAILED)?;
        let data = reader.fill_buf().map_err(|_| FAILED)?;
        if data.is_empty() || line.len() + data.len() > 4096 {
            return Err(FAILED.into());
        }
        let n = data.len();
        line.extend_from_slice(data);
        reader.consume(n);
        if line.contains(&b'\n') {
            if line.last() != Some(&b'\n') {
                return Err(FAILED.into());
            }
            return serde_json::from_slice(&line).map_err(|_| FAILED.into());
        }
    }
}
fn write(mut socket: &TcpStream, value: Value) -> Result<()> {
    socket
        .set_write_timeout(Some(TIMEOUT))
        .map_err(|_| FAILED)?;
    writeln!(socket, "{value}").map_err(|_| FAILED.into())
}
fn serve(socket: TcpStream, secret: &hmac::Key, tx: &async_channel::Sender<Event>) -> Result<()> {
    socket.set_nonblocking(false).map_err(|_| FAILED)?;
    let nonce = key::random::<24>()?;
    let pid = std::process::id();
    write(&socket, json!({"version":1,"pid":pid,"nonce":nonce}))?;
    let m = read(&socket)?;
    if m["version"] != 1 || m["pid"] != pid || m.as_object().is_none_or(|v| v.len() != 4) {
        return Err(FAILED.into());
    }
    let action = match m["method"].as_str() {
        Some("stop") => Action::Stop,
        Some("show") => Action::Show,
        Some("status") => Action::Status,
        _ => return Err(FAILED.into()),
    };
    verify(&m["proof"], secret, action.method(), pid, &nonce)?;
    dispatch(tx, action, Duration::from_millis(1500))?;
    write(
        &socket,
        json!({"accepted":true,"proof":signed(secret,"accepted",pid,&nonce)}),
    )
}
impl Server {
    fn start(dir: &Path, tx: async_channel::Sender<Event>) -> Result<Self> {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| FAILED)?;
        #[cfg(target_os = "macos")]
        crate::host::listener::isolate(&socket).map_err(|_| FAILED)?;
        socket.set_nonblocking(true).map_err(|_| FAILED)?;
        let port = socket.local_addr().map_err(|_| FAILED)?.port();
        let key = Zeroizing::new(key::random::<32>()?);
        let mut record = Zeroizing::new(format!("{}:{port}:", std::process::id()).into_bytes());
        record.extend_from_slice(key.as_bytes());
        let secret = hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes());
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        let worker = thread::Builder::new()
            .name("workspace-control".into())
            .spawn(move || {
                // One incomplete local handshake must not block the next CLI
                // request. Keep at most four workers, reaping completed handles.
                let secret = Arc::new(secret);
                let mut active: Vec<thread::JoinHandle<()>> = Vec::new();
                while !flag.load(Ordering::Acquire) {
                    active.retain(|t| !t.is_finished());
                    match socket.accept() {
                        Ok((stream, peer)) if peer.ip().is_loopback() && active.len() < 4 => {
                            let secret = secret.clone();
                            let tx = tx.clone();
                            if let Ok(h) = thread::Builder::new()
                                .name("workspace-request".into())
                                .spawn(move || {
                                    let _ = serve(stream, &secret, &tx);
                                })
                            {
                                active.push(h);
                            }
                        }
                        _ => thread::park_timeout(Duration::from_millis(25)),
                    }
                }
                drop(socket);
                for task in active {
                    let _ = task.join();
                }
            })
            .map_err(|_| FAILED)?;
        let server = Self {
            done,
            worker: Some(worker),
            dir: dir.into(),
            record,
        };
        let exists = key::read_named(dir, FILE).map_err(|_| FAILED)?.is_some();
        key::save_named(dir, FILE, server.record.clone(), exists).map_err(|_| FAILED)?;
        Ok(server)
    }
}

fn send(dir: &Path, action: Action) -> Result<u32> {
    let record = key::read_named(dir, FILE)
        .map_err(|_| FAILED)?
        .ok_or(FAILED)?;
    let mut fields = std::str::from_utf8(&record).map_err(|_| FAILED)?.split(':');
    let pid = fields
        .next()
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|p| *p > 0)
        .ok_or(FAILED)?;
    let port = fields
        .next()
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|p| *p >= 1024)
        .ok_or(FAILED)?;
    let material = fields
        .next()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(FAILED)?;
    if fields.next().is_some() {
        return Err(FAILED.into());
    }
    let secret = hmac::Key::new(hmac::HMAC_SHA256, material.as_bytes());
    let socket =
        TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), TIMEOUT)
            .map_err(|_| FAILED)?;
    let challenge = read(&socket)?;
    let nonce = challenge["nonce"]
        .as_str()
        .filter(|s| s.len() == 48 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(FAILED)?;
    if challenge["version"] != 1 || challenge["pid"] != pid {
        return Err(FAILED.into());
    }
    let method = action.method();
    write(
        &socket,
        json!({"version":1,"pid":pid,"method":method,"proof":signed(&secret,method,pid,nonce)}),
    )?;
    let ack = read(&socket)?;
    if ack["accepted"] != true {
        return Err(FAILED.into());
    }
    verify(&ack["proof"], &secret, "accepted", pid, nonce)?;
    Ok(pid)
}

pub(crate) fn cli() {
    if cfg!(feature = "snapshot") {
        return;
    }
    let mut args = std::env::args_os().skip(1);
    let Some(action) = args.next().and_then(|s| match s.to_str() {
        Some("--status") => Some(Action::Status),
        Some("--show") => Some(Action::Show),
        Some("--stop") => Some(Action::Stop),
        _ => None,
    }) else {
        return;
    };
    if args.next().is_some() {
        std::process::exit(2);
    }
    let result = data_path(|name| std::env::var_os(name).map(PathBuf::from))
        .ok_or_else(|| FAILED.to_owned())
        .and_then(|dir| send(&dir, action));
    match result {
        Ok(pid) => println!(
            "{}",
            json!({"pid":pid,"accepted":true,"method":action.method()})
        ),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
    std::process::exit(0)
}
impl Workspace {
    pub(crate) fn start_control(&mut self) {
        if cfg!(feature = "snapshot") {
            return;
        }
        let Some(db) = &self.local else { return };
        let Ok(dir) = db.directory() else { return };
        match Server::start(dir, self.tx.clone()) {
            Ok(service) => self.host.controller = Some(service),
            Err(e) => self.notice = e,
        }
        #[cfg(target_os = "macos")]
        {
            self.host.keep_running =
                db.get("background_on_close").ok().flatten().as_deref() == Some("1");
        }
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn toggle_background(&mut self, cx: &mut Context<Self>) {
        if let Some(db) = &self.local {
            let enabled = !self.host.keep_running;
            match db.set("background_on_close", if enabled { "1" } else { "0" }) {
                Ok(()) => self.host.keep_running = enabled,
                Err(e) => self.notice = e,
            }
        }
        cx.notify();
    }
}
#[cfg(test)]
mod tests {
    use super::{Action, Event, FILE, Ipv4Addr, Server, TcpStream, json, read, send, write};
    #[test]
    fn control_authentication_targets_the_live_instance_and_never_signals_pid() {
        let dir = crate::store::private_test_dir();
        let (tx, rx) = async_channel::bounded(1);
        let server = Server::start(dir.path(), tx.clone()).unwrap();
        // With no event loop, a live channel is not a healthy workspace.
        assert!(
            super::dispatch(&tx, Action::Status, std::time::Duration::from_millis(30)).is_err()
        );
        let Event::Control(expired) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(expired.action(), None);
        assert!(rx.is_empty());
        let port = std::str::from_utf8(&server.record)
            .unwrap()
            .split(':')
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let m = read(&s).unwrap();
        write(
            &s,
            json!({"version":1,"pid":m["pid"],"method":"stop","proof":"0".repeat(64)}),
        )
        .unwrap();
        assert!(read(&s).is_err());
        assert!(rx.is_empty());
        let slow = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let _challenge = read(&slow).unwrap();
        assert!(tx.try_send(Event::Chunk(42, String::new())).is_ok());
        std::thread::scope(|scope| {
            let server_loop = scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(125));
                assert!(matches!(rx.try_recv(), Ok(Event::Chunk(42, _))));
                for (op, result) in [
                    (Action::Status, true),
                    (Action::Show, true),
                    (Action::Stop, false),
                    (Action::Stop, true),
                ] {
                    let Event::Control(req) = rx.recv_blocking().unwrap() else {
                        panic!()
                    };
                    assert_eq!(req.action(), Some(op));
                    req.answer(result);
                }
            });
            assert_eq!(
                send(dir.path(), Action::Status).unwrap(),
                std::process::id()
            );
            assert!(send(dir.path(), Action::Show).is_ok());
            assert!(send(dir.path(), Action::Stop).is_err());
            assert!(send(dir.path(), Action::Stop).is_ok());
            server_loop.join().unwrap();
        });
        drop(slow);
        drop(server);
        assert!(!dir.path().join(FILE).exists());
        assert!(send(dir.path(), Action::Stop).is_err());
    }
}
