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
    Settings,
    Stop,
}
impl Action {
    fn method(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Show => "show",
            Self::Settings => "settings",
            Self::Stop => "stop",
        }
    }
}
/// The CLI never receives extension IDs, credentials, paths or user content.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Status {
    extension_port: Option<u16>,
    connected_extensions: usize,
}

impl Status {
    fn transcript(&self) -> String {
        format!(
            "status:{}:{}",
            self.extension_port.unwrap_or(0),
            self.connected_extensions
        )
    }
}

pub(crate) struct Request {
    action: Action,
    deadline: std::time::Instant,
    reply: std::sync::mpsc::SyncSender<Option<Status>>,
}
impl Request {
    pub(crate) fn action(&self) -> Option<Action> {
        (std::time::Instant::now() < self.deadline).then_some(self.action)
    }
    pub(crate) fn answer(self, ok: bool) {
        if ok {
            let _ = self.reply.try_send(None);
        }
    }
    pub(crate) fn report(self, host: &Host) {
        let _ = self.reply.try_send(Some(Status {
            extension_port: host.server.as_ref().map(wire::Server::port),
            connected_extensions: host.peers.iter().filter(|p| host.active(**p)).count(),
        }));
    }
}
fn dispatch(
    tx: &async_channel::Sender<Event>,
    action: Action,
    limit: Duration,
) -> Result<Option<Status>> {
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
    rx.recv_timeout(wait).map_err(|_| FAILED.into())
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
        Some("settings") => Action::Settings,
        Some("status") => Action::Status,
        _ => return Err(FAILED.into()),
    };
    verify(&m["proof"], secret, action.method(), pid, &nonce)?;
    let status = dispatch(tx, action, Duration::from_millis(1500))?;
    let mut ack = json!({"accepted":true,"proof":signed(secret,"accepted",pid,&nonce)});
    if let Some(status) = status {
        ack["status_proof"] = json!(signed(secret, &status.transcript(), pid, &nonce));
        ack["status"] = json!(status);
    }
    write(&socket, ack)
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

fn send(dir: &Path, action: Action) -> Result<Value> {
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
    let mut receipt = json!({"pid":pid,"accepted":true,"method":method});
    if action == Action::Status
        && let Some(status) = ack.get("status")
    {
        let status: Status = serde_json::from_value(status.clone()).map_err(|_| FAILED)?;
        if status.extension_port.is_some_and(|p| p < 1024) {
            return Err(FAILED.into());
        }
        verify(
            &ack["status_proof"],
            &secret,
            &status.transcript(),
            pid,
            nonce,
        )?;
        receipt["status"] = json!(status);
    }
    Ok(receipt)
}

#[derive(Debug, PartialEq, Eq)]
enum Invocation {
    Start,
    StopAndWait,
    Control(Action),
    Help,
    Version,
}

const HELP: &str = "CMspark Native
  start          前台启动，已有实例时查询状态
  --status       查询工作区和扩展连接
  --show         显示正在运行的工作区
  --settings     打开设置和配对入口
  --stop         请求正常退出，未保存的内容可能阻止退出
  --version      查看版本
  --licenses     查看第三方许可";

/// Support the former Companion's foreground commands without interpreting
/// its process files or redirecting an explicitly selected legacy profile.
fn command(
    mut args: impl Iterator<Item = std::ffi::OsString>,
    legacy_directory: bool,
) -> Result<Option<Invocation>> {
    let first = args.next();
    let usage = "独立版支持 start、--status、--show、--settings、--stop。常驻选项在本机设置中。";
    let action = match first.as_ref().and_then(|s| s.to_str()) {
        Some(flag @ ("--help" | "-h" | "--version" | "-V" | "version")) => {
            if args.next().is_some() {
                return Err(usage.into());
            }
            return Ok(Some(if matches!(flag, "--help" | "-h") {
                Invocation::Help
            } else {
                Invocation::Version
            }));
        }
        Some("--status") => Action::Status,
        Some("--show") => Action::Show,
        Some("--settings") => Action::Settings,
        Some("--stop") => Action::Stop,
        Some(legacy @ ("start" | "status" | "stop" | "daemon" | "settings" | "settings-ui")) => {
            if legacy_directory {
                return Err("指定了旧版数据目录。独立版不会控制这个实例。".into());
            }
            let sub = if legacy == "daemon" {
                Some(args.next().ok_or(usage)?)
            } else {
                None
            };
            match sub.as_ref().and_then(|s| s.to_str()).unwrap_or(legacy) {
                "start" if args.next().is_none() => return Ok(Some(Invocation::Start)),
                "status" => Action::Status,
                "stop" if args.next().is_none() => return Ok(Some(Invocation::StopAndWait)),
                "settings" | "settings-ui" if sub.is_none() => {
                    if args.next().is_some() {
                        return Err("独立版不通过命令行读写配置和配对码。请打开应用设置。".into());
                    }
                    Action::Settings
                }
                _ => return Err(usage.into()),
            }
        }
        Some("settings-web" | "settings-cli" | "--ws-secret") => {
            return Err("请使用 --settings 打开本机设置。".into());
        }
        Some("--daemonize") => return Err(usage.into()),
        _ => return Ok(None),
    };
    if args.next().is_some() {
        return Err(usage.into());
    }
    Ok(Some(Invocation::Control(action)))
}

/// Crash recovery must not treat an old control record as proof of ownership.
/// Only the Store's regular private lock can distinguish a stale record from
/// a live notebook. Store::open still takes the authoritative lock on launch.
fn cold(dir: &Path) -> bool {
    let missing = |path: &Path| matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
    if missing(dir) {
        return true;
    }
    match key::private_file(dir, "native.lock") {
        Ok(Some(file)) => file.try_lock().is_ok(),
        Ok(None) => missing(&dir.join(FILE)),
        Err(_) => false,
    }
}

/// The legacy installer assumes stop has released the workspace before it
/// replaces files. The native --stop API remains an asynchronous request.
fn stop_and_wait(dir: &Path, limit: Duration) -> Result<Value> {
    if cold(dir) {
        return Ok(json!({"method":"stop","accepted":false,"stopped":true}));
    }
    let mut receipt = send(dir, Action::Stop)?;
    let start = std::time::Instant::now();
    loop {
        if matches!(dir.join(FILE).symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
            && cold(dir)
        {
            receipt["stopped"] = json!(true);
            return Ok(receipt);
        }
        let remaining = limit.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err("尚未确认工作区退出，请检查桌面提示后再替换应用。".into());
        }
        thread::sleep(remaining.min(Duration::from_millis(100)));
    }
}

/// A second ordinary launch should present the authenticated owner, never
/// create a second editor. The launching process does not retry an action.
#[cfg(feature = "standalone")]
pub(crate) fn raise_existing(dir: &Path) -> bool {
    if std::env::args_os().len() != 1 || cold(dir) {
        return false;
    }
    let start = std::time::Instant::now();
    while !dir.join(FILE).exists() && start.elapsed() < TIMEOUT {
        thread::sleep(Duration::from_millis(25));
    }
    send(dir, Action::Show).is_ok()
}

pub(crate) fn cli() {
    if cfg!(feature = "snapshot") {
        return;
    }
    let invocation = match command(
        std::env::args_os().skip(1),
        std::env::var_os("CMSPARK_DATA_DIR").is_some_and(|dir| !dir.is_empty()),
    ) {
        Ok(Some(Invocation::Help)) => {
            println!("{HELP}");
            #[cfg(all(feature = "standalone", any(target_os = "linux", windows)))]
            println!(
                "  --install-user   安装到当前用户目录\n  --rollback-user  回退到上一版本\n  --uninstall-user 卸载当前用户的程序"
            );
            std::process::exit(0);
        }
        Ok(Some(Invocation::Version)) => {
            println!("{}", crate::updates::build_label());
            std::process::exit(0);
        }
        Ok(Some(action)) => action,
        Ok(None) => return,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    let Some(dir) = data_path(|name| std::env::var_os(name).map(PathBuf::from)) else {
        eprintln!("{FAILED}");
        std::process::exit(1);
    };
    let result = match invocation {
        Invocation::Start | Invocation::Control(Action::Settings) if cold(&dir) => return,
        // Existing workspace: verify health. Never spawn a second owner.
        Invocation::Start => send(&dir, Action::Status),
        Invocation::StopAndWait => stop_and_wait(&dir, Duration::from_secs(20)),
        Invocation::Control(action) => send(&dir, action),
        Invocation::Help | Invocation::Version => return,
    };
    match result {
        Ok(receipt) => println!("{receipt}"),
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
        self.restore_outbound();
        let Some(db) = &self.local else { return };
        // Only an explicit choice should change the default. In particular,
        // loading a fresh notebook must not persist a preference on its own.
        self.host.keep_running = match db.get("background_on_close") {
            Ok(None) => true,
            Ok(Some(value)) => value == "1",
            Err(e) => {
                self.notice = e;
                false
            }
        };
        let Ok(dir) = db.directory() else { return };
        match Server::start(dir, self.tx.clone()) {
            Ok(service) => self.host.controller = Some(service),
            Err(e) => self.notice = e,
        }
    }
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
    #[cfg(not(feature = "snapshot"))]
    #[gpui_kit::test]
    fn close_preserves_active_turn_and_respects_an_explicit_exit_preference(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::VisualTestContext;
        use std::sync::atomic::Ordering;

        let dir = crate::store::private_test_dir();
        let (window, app) = crate::tests::fixture(cx, false);
        let mut visual = VisualTestContext::from_window(window, cx);
        let run = visual.update(|w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(crate::store::Store::open(dir.path()).unwrap());
                s.start_control();
                assert!(s.host.controller.is_some());
                let task = s.local.as_mut().unwrap().begin("合成对话", false).unwrap();
                s.set_input("保留草稿".to_owned(), w, cx);
                s.studio.caption_prompt = Some(uuid::Uuid::new_v4());
                task
            })
        });
        assert!(!visual.simulate_close());
        assert!(!run.cancel.load(Ordering::Acquire));
        visual.update(|_, cx| {
            app.update(cx, |s, cx| {
                assert!(!s.studio.quitting && s.studio.caption_prompt.is_none());
                assert_eq!(s.input.read(cx).value().as_ref(), "保留草稿");
                assert!(s.local.as_mut().unwrap().delta(run.ticket, "继续生成"));
                s.toggle_background(cx);
                assert!(!s.host.keep_running);
                s.host.controller = None;
                s.start_control();
                assert!(!s.host.keep_running);
                s.toggle_background(cx);
                s.host.controller = None;
                s.start_control();
                assert!(s.host.keep_running);
                s.toggle_background(cx);
            });
        });
        assert!(visual.simulate_close());
        assert!(run.cancel.load(Ordering::Acquire));
        assert!(app.read_with(cx, |s, _| s.studio.quitting));
    }

    #[cfg(all(target_os = "macos", not(feature = "snapshot")))]
    #[gpui_kit::test]
    fn close_shortcut_and_dock_reopen_keep_the_original_workspace(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{VisualTestContext, test::TestWindowExt};

        let dir = crate::store::private_test_dir();
        let (window, app) = crate::tests::fixture(cx, false);
        let mut visual = VisualTestContext::from_window(window, cx);
        visual.update(|w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(crate::store::Store::open(dir.path()).unwrap());
                s.start_control();
                s.set_input("保留输入".to_owned(), w, cx);
                s.studio.caption_prompt = Some(uuid::Uuid::new_v4());
            });
            w.render_frame(cx);
            w.click("composer", cx);
        });
        visual.simulate_keystrokes("cmd-w");
        visual.update(|w, cx| {
            app.update(cx, |s, cx| {
                assert!(!s.studio.quitting && s.studio.caption_prompt.is_none());
                assert_eq!(s.input.read(cx).value().as_ref(), "保留输入");
                s.page(crate::Page::Tasks, w, cx);
            });
            w.render_frame(cx);
            assert!(w.find("stay-in-menu").visible());
            w.click("hide-workspace", cx);
        });
        let other = cx.add_empty_window().update(|w, _| {
            w.activate_window();
            w.window_handle()
        });
        assert_eq!(cx.read(|cx| cx.active_window()), Some(other));
        cx.update(crate::studio::reopen);
        assert_eq!(cx.read(|cx| cx.active_window()), Some(window));
        assert!(app.read_with(cx, |s, _| s.page == crate::Page::Tasks
            && !s.studio.quitting));
        assert!(cx.windows().contains(&other));
    }

    #[gpui_kit::test]
    fn close_without_a_restore_path_never_strands_a_hidden_application(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (window, app) = crate::tests::fixture(cx, false);
        cx.update(|cx| {
            app.update(cx, |s, _| {
                s.host.keep_running = true;
                assert!(!s.can_background());
            })
        });
        assert!(gpui_kit::VisualTestContext::from_window(window, cx).simulate_close());
        assert!(app.read_with(cx, |s, _| s.studio.quitting));
    }

    #[test]
    fn aliases_are_exact_and_never_target_a_legacy_profile() {
        use super::Invocation::{Control, Help, Start, StopAndWait, Version};
        let parse =
            |s: &str, overridden| super::command(s.split_whitespace().map(Into::into), overridden);
        for (name, action) in [("status", Action::Status), ("stop", Action::Stop)] {
            for legacy in [name.to_owned(), format!("daemon {name}")] {
                let expected = if action == Action::Stop {
                    StopAndWait
                } else {
                    Control(action)
                };
                assert_eq!(parse(&legacy, false), Ok(Some(expected)));
                assert!(parse(&legacy, true).is_err());
                assert!(parse(&format!("{legacy} --force"), false).is_err());
            }
            assert_eq!(parse(&format!("--{name}"), true), Ok(Some(Control(action))));
        }
        assert_eq!(parse("--show", false), Ok(Some(Control(Action::Show))));
        for flag in ["--version", "-V", "version"] {
            assert_eq!(parse(flag, true), Ok(Some(Version)));
        }
        for flag in ["--help", "-h"] {
            assert_eq!(parse(flag, false), Ok(Some(Help)));
        }
        for spelling in ["start", "daemon start"] {
            assert_eq!(parse(spelling, false), Ok(Some(Start)));
            assert!(parse(spelling, true).is_err());
        }
        for spelling in ["--settings", "settings", "settings-ui"] {
            assert_eq!(parse(spelling, false), Ok(Some(Control(Action::Settings))));
        }
        assert!(parse("settings", true).is_err());
        for invalid in [
            "daemon",
            "daemon start --daemonize",
            "start --companion",
            "daemon --stop",
            "daemon settings",
            "settings-web",
            "--daemonize",
            "--ws-secret",
            "--version --status",
            "settings --ws-secret",
            "--stop --force",
        ] {
            assert!(parse(invalid, false).is_err());
        }
        for unrelated in ["", "--jobs", "--meeting", "--companion"] {
            assert_eq!(parse(unrelated, false), Ok(None));
        }
    }

    #[test]
    fn legacy_stop_waits_for_release_and_does_not_retry_the_command() {
        use std::time::Duration;
        let dir = crate::store::private_test_dir();
        let db = crate::store::Store::open(dir.path()).unwrap();
        let (tx, rx) = async_channel::bounded(2);
        let server = Server::start(dir.path(), tx).unwrap();
        let approve = || {
            let Event::Control(request) = rx.recv_blocking().unwrap() else {
                panic!()
            };
            assert_eq!(request.action(), Some(Action::Stop));
            request.answer(true);
        };
        std::thread::scope(|scope| {
            let first = scope.spawn(|| super::stop_and_wait(dir.path(), Duration::ZERO));
            approve();
            assert!(first.join().unwrap().is_err());
            assert!(rx.is_empty());
            let second = scope.spawn(|| super::stop_and_wait(dir.path(), Duration::from_secs(3)));
            approve();
            drop(server);
            assert!(!second.is_finished(), "the notebook lock is still held");
            drop(db);
            assert_eq!(second.join().unwrap().unwrap()["stopped"], true);
        });
        let idle = super::stop_and_wait(dir.path(), Duration::ZERO).unwrap();
        assert_eq!(idle["accepted"], false);
        assert_eq!(idle["stopped"], true);
    }

    #[test]
    fn stale_control_record_never_blocks_foreground_launch_or_replaces_a_live_owner() {
        let dir = crate::store::private_test_dir();
        assert!(super::cold(dir.path()));
        assert!(super::cold(&dir.path().join("new")));
        let db = crate::store::Store::open(dir.path()).unwrap();
        let file = dir.path().join(FILE);
        assert!(!super::cold(dir.path()));
        std::fs::write(&file, b"stale").unwrap();
        assert!(!super::cold(dir.path()));
        drop(db);
        assert!(super::cold(dir.path()));
        assert_eq!(std::fs::read(file).unwrap(), b"stale");
        #[cfg(unix)]
        {
            let lock = dir.path().join("native.lock");
            std::fs::remove_file(&lock).unwrap();
            std::os::unix::fs::symlink(dir.path().join("outside"), &lock).unwrap();
            assert!(!super::cold(dir.path()));
        }
    }

    #[gpui_kit::test]
    fn control_pump_survives_the_last_viewer_closing(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::test::TestWindowExt;
        let (main, app) = crate::tests::fixture(cx, false);
        let tx = app.read_with(cx, |s, _| s.tx.clone());
        for _ in 0..2 {
            tx.try_send(Event::Menu(crate::menu::Command::Chat))
                .unwrap();
            cx.run_until_parked();
            let chat = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
            chat.update(cx, |_, w, cx| {
                w.render_frame(cx);
                w.click("overlay-return", cx);
            })
            .unwrap();
            cx.run_until_parked();
            assert_eq!(cx.windows(), vec![main]);
            let (reply, rx) = std::sync::mpsc::sync_channel(1);
            tx.try_send(Event::Control(super::Request {
                action: Action::Status,
                deadline: std::time::Instant::now() + super::TIMEOUT,
                reply,
            }))
            .unwrap();
            cx.run_until_parked();
            assert!(
                rx.try_recv().is_ok_and(|s| s.is_some()),
                "main pump dropped after chat"
            );
        }
    }

    #[gpui_kit::test]
    fn main_inputs_remain_observed_after_a_compact_view_closes(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::test::TestWindowExt;
        let (main, app) = crate::tests::fixture(cx, false);
        cx.update(|cx| app.update(cx, crate::mini::chat::open));
        cx.run_until_parked();
        let chat = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
        chat.update(cx, |_, w, cx| {
            w.render_frame(cx);
            w.click("overlay-return", cx);
        })
        .unwrap();
        cx.run_until_parked();
        main.update(cx, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.chosen = "fixture".into();
                s.model.update(cx, |i, cx| i.set_value("fixture", w, cx));
                s.save = None;
                s.base
                    .update(cx, |i, cx| i.set_value("http://127.0.0.1:9942", w, cx));
                s.input.update(cx, |i, cx| {
                    i.set_value("主窗口草稿", w, cx);
                    cx.emit(crate::InputEvent::Change);
                });
            })
        })
        .unwrap();
        cx.run_until_parked();
        app.read_with(cx, |s, cx| {
            // Editing a destination invalidates the form, while the active
            // connection must stay intact until the replacement is saved.
            assert!(s.model.read(cx).value().is_empty(), "stale draft model");
            assert_eq!(s.chosen, "fixture");
            assert_eq!(s.input.read(cx).value().as_ref(), "主窗口草稿");
            assert!(s.save.is_some(), "draft event was lost");
        });
    }
    #[gpui_kit::test]
    fn settings_control_reaches_the_existing_window_and_refuses_during_shutdown(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::AppContext;
        let (window, app) = crate::tests::fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                let invoke =
                    |s: &mut crate::Workspace,
                     action,
                     w: &mut gpui_kit::Window,
                     cx: &mut gpui_kit::Context<crate::Workspace>| {
                        let (reply, rx) = std::sync::mpsc::sync_channel(1);
                        s.receive(
                            Event::Control(super::Request {
                                action,
                                deadline: std::time::Instant::now() + super::TIMEOUT,
                                reply,
                            }),
                            w,
                            cx,
                        );
                        rx.try_recv()
                    };
                let status = invoke(s, Action::Status, w, cx).unwrap().unwrap();
                assert_eq!(status.extension_port, None);
                assert_eq!(status.connected_extensions, 0);
                assert!(s.page == crate::Page::Chat);
                assert!(invoke(s, Action::Settings, w, cx).is_ok());
                assert!(s.page == crate::Page::Settings);
                s.page(crate::Page::Chat, w, cx);
                s.studio.quitting = true;
                assert!(invoke(s, Action::Settings, w, cx).is_err());
                assert!(invoke(s, Action::Status, w, cx).is_err());
                assert!(s.page == crate::Page::Chat);
                s.studio.quitting = false;
            })
        })
        .unwrap();
    }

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
                    (Action::Settings, true),
                    (Action::Stop, false),
                    (Action::Stop, true),
                ] {
                    let Event::Control(req) = rx.recv_blocking().unwrap() else {
                        panic!()
                    };
                    assert_eq!(req.action(), Some(op));
                    if op == Action::Status {
                        req.reply
                            .try_send(Some(super::Status {
                                extension_port: Some(35864),
                                connected_extensions: 1,
                            }))
                            .unwrap();
                    } else {
                        req.answer(result);
                    }
                }
            });
            assert_eq!(
                send(dir.path(), Action::Status).unwrap(),
                json!({"pid":std::process::id(),"method":"status","accepted":true,
                    "status":{"extension_port":35864,"connected_extensions":1}})
            );
            assert!(send(dir.path(), Action::Show).is_ok());
            assert_eq!(
                send(dir.path(), Action::Settings).unwrap()["method"],
                "settings"
            );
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
