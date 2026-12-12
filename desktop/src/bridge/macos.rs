//! The only supported launch path is native/launcher.c with a private stdin pipe.
//! Never discover a daemon, read a token file, follow redirects or reconnect.
use super::protocol::{BOOT_MAX, Grant, MAX_MESSAGE, Session, decode, exact, ready};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{ErrorKind, Read},
    net::{Ipv4Addr, TcpStream},
    os::{
        fd::{AsFd, AsRawFd},
        unix::fs::FileTypeExt,
    },
    sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use tungstenite::{
    Error, Message, WebSocket,
    client::{IntoClientRequest, client_with_config},
    protocol::{WebSocketConfig, frame::coding::CloseCode},
};
use zeroize::Zeroizing;

type Socket = WebSocket<TcpStream>;
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
const ORIGIN: &str = "cmspark-desktop-native://local";

fn parent_pid() -> libc::pid_t {
    // SAFETY: getppid takes no arguments and returns the current parent.
    unsafe { libc::getppid() }
}

fn inherited_grant(parent: libc::pid_t) -> Option<Grant> {
    if parent <= 1 {
        return None;
    }
    let mut pipe = File::from(std::io::stdin().as_fd().try_clone_to_owned().ok()?);
    if !pipe.metadata().ok()?.file_type().is_fifo() {
        return None;
    }
    // Detach stdin before reading the sole issuer frame. Avoid buffered stdin,
    // inheritance and the OS reusing fd 0 for a socket when the pipe closes.
    let null = File::open("/dev/null").ok()?;
    // SAFETY: both descriptors are valid. start is called before GPUI startup.
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } < 0 {
        return None;
    }
    let mut bytes = Zeroizing::new([0u8; BOOT_MAX + 1]);
    let mut len = 0;
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut fd = libc::pollfd {
        fd: pipe.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: the read end is owned only by this process after spawn. A FIFO
    // whose writer already exited may have no pending macOS poll event at EOF.
    if unsafe { libc::fcntl(fd.fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return None;
    }
    while parent == parent_pid() && Instant::now() < deadline {
        match pipe.read(&mut bytes[len..]) {
            Ok(0) if parent_pid() == parent => return Grant::parse(&bytes[..len]),
            Ok(n) if n > 0 && n + len <= BOOT_MAX => len += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                // SAFETY: fd refers to the open private pipe and is one pollfd.
                if unsafe { libc::poll(&mut fd, 1, 100) } < 0 {
                    return None;
                }
            }
            _ => return None,
        }
    }
    None
}

pub(super) fn start() -> Result<(Sender<Value>, Receiver<Value>), String> {
    let parent = parent_pid();
    let grant = inherited_grant(parent).ok_or("请从 CMspark 启动原生桌面")?;
    let (submit, commands) = mpsc::channel();
    // Back-pressure cumulative output when the renderer is busy or starting.
    let (events, receive) = mpsc::sync_channel(16);
    thread::Builder::new()
        .name("cmspark-desktop".into())
        .spawn(move || {
            let closed = serve(parent, grant, commands, &events).unwrap_or(false);
            let terminal = if closed || parent != parent_pid() {
                "desktop.close"
            } else {
                "desktop.offline"
            };
            let _ = events.send(json!({"type":terminal}));
        })
        .map_err(|_| "无法启动原生桌面通道")?;
    Ok((submit, receive))
}

fn transmit(socket: &mut Socket, frame: Value) -> Option<()> {
    socket.send(Message::Text(frame.to_string().into())).ok()
}

fn auth_frame(socket: &mut Socket, parent: libc::pid_t, deadline: Instant) -> Option<Value> {
    while parent_pid() == parent {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        socket.get_ref().set_read_timeout(Some(remaining)).ok()?;
        match socket.read().ok()? {
            Message::Text(raw) if parent_pid() == parent && Instant::now() < deadline => {
                return decode(&raw);
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => return None,
        }
    }
    None
}

fn authenticate(parent: libc::pid_t, grant: Grant) -> Option<(Socket, Value)> {
    let deadline = Instant::now() + AUTH_TIMEOUT;
    let stream =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, grant.port).into(), AUTH_TIMEOUT).ok()?;
    stream.set_nodelay(true).ok()?;
    stream.set_write_timeout(Some(AUTH_TIMEOUT)).ok()?;
    stream.set_read_timeout(Some(AUTH_TIMEOUT)).ok()?;
    // client_with_config uses only this connected stream. No proxy, DNS or 3xx.
    let mut request = format!("ws://127.0.0.1:{}/desktop", grant.port)
        .into_client_request()
        .ok()?;
    request.headers_mut().insert("Origin", ORIGIN.parse().ok()?);
    let config = WebSocketConfig::default()
        .max_message_size(Some(BOOT_MAX))
        .max_frame_size(Some(BOOT_MAX));
    let (mut socket, _) = client_with_config(request, stream, Some(config)).ok()?;
    let hello = grant.hello(&auth_frame(&mut socket, parent, deadline)?)?;
    transmit(&mut socket, hello)?;
    let proof = grant.prove(&auth_frame(&mut socket, parent, deadline)?)?;
    transmit(&mut socket, proof)?;
    let ready = ready(&auth_frame(&mut socket, parent, deadline)?)?;
    socket.set_config(|config| {
        config.max_frame_size = Some(MAX_MESSAGE);
        config.max_message_size = Some(MAX_MESSAGE);
    });
    socket
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(40)))
        .ok()?;
    Some((socket, ready))
}

/// One thread owns all WebSocket reads, pongs and writes. The short read timeout
/// bounds UI submission latency even if Companion has nothing to send.
fn serve(
    parent: libc::pid_t,
    grant: Grant,
    commands: Receiver<Value>,
    events: &SyncSender<Value>,
) -> Option<bool> {
    let (mut socket, ready) = authenticate(parent, grant)?;
    if parent_pid() != parent || !matches!(commands.try_recv(), Err(TryRecvError::Empty)) {
        return None;
    }
    events.send(ready).ok()?;
    let mut session = Session::default();
    while parent_pid() == parent {
        match socket.read() {
            Ok(Message::Text(raw)) => {
                let f = decode(&raw)?;
                if f["type"] == "desktop.close" && exact(&f, &["type"]) {
                    let _ = socket.close(None);
                    return Some(true);
                }
                if let Some(reply) = session.receive(f) {
                    events.send(reply).ok()?;
                }
            }
            Ok(Message::Close(reason)) => {
                let _ = socket.flush();
                return Some(reason.is_some_and(|c| {
                    c.code == CloseCode::Normal && c.reason == "desktop.host.revoked"
                }));
            }
            Ok(Message::Ping(_) | Message::Pong(_)) => {}
            Err(Error::Io(e))
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            _ => return None,
        }
        // Limit each batch to avoid starving terminal replies under input load.
        for _ in 0..16 {
            let command = match commands.try_recv() {
                Ok(v) => v,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    let _ = socket.close(None);
                    return Some(true);
                }
            };
            if parent_pid() != parent {
                return Some(true);
            }
            let id = command["id"]
                .as_str()
                .filter(|s| s.len() <= 800)
                .map(str::to_owned);
            if let Some(frames) = session.submit(command) {
                for f in frames {
                    transmit(&mut socket, f)?;
                }
            } else if let Some(id) = id {
                events.send(json!({"type":"desktop.error","id":id,"error_code":"DESKTOP_METHOD_DENIED"})).ok()?;
            }
        }
    }
    Some(true)
}
