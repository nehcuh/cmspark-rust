//! A separate copy of this executable supervises a single private Chrome job.
//! The worker authenticates its parent before creating a profile. Chrome
//! inherits only the two CDP handles, never the lifetime/control channel.
#[path = "windows/launch.rs"]
mod launch;
#[path = "windows/protection.rs"]
mod protection;
use crate::browser::handshake::{
    HANDSHAKE_LEN, LaunchHandshake, PendingWorkerHandle, ProcessExitState, ProfileIdentity,
    WORKER_EXIT_CLEANUP_FAILED, WORKER_EXIT_PRE_SPAWN_FAILED, WorkerAck, check_process_exited,
    path_definitely_absent,
};
use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read, Write},
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    ptr::{null, null_mut},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT},
    System::{
        Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Pipes::{
            CreatePipe, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId, PeekNamedPipe,
        },
        Threading::{
            CREATE_NO_WINDOW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            QueryFullProcessImageNameW, WaitForSingleObject,
        },
    },
};
#[cfg(not(test))]
const MODE: &str = "--cmspark-private-browser-worker";
#[cfg(test)]
const MODE: &str = "browser::worker::internal_worker";

pub fn run_worker_if_requested() {
    if std::env::args_os().nth(1).is_some_and(|s| s == MODE) {
        std::process::exit(worker_exit_code());
    }
}

#[cfg(test)]
#[test]
#[ignore = "private worker entry"]
fn internal_worker() {
    if std::env::args_os().nth(2).is_some_and(|s| s == MODE) {
        std::process::exit(worker_exit_code());
    }
}

fn worker_exit_code() -> i32 {
    worker()
}

fn refused() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn pair() -> io::Result<(File, File)> {
    let (mut read, mut write) = (null_mut(), null_mut());
    // SAFETY: valid out-pointers. Non-inheritable handles gain one owner
    // each; only Command's explicit stdio duplicates reach the supervisor.
    unsafe {
        if CreatePipe(&mut read, &mut write, null(), 0) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((File::from_raw_handle(read), File::from_raw_handle(write)))
    }
}

fn available(pipe: HANDLE) -> io::Result<usize> {
    let mut n = 0;
    // SAFETY: the kernel validates this borrowed pipe and fills one DWORD.
    unsafe {
        if PeekNamedPipe(pipe, null_mut(), 0, null_mut(), &mut n, null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(n as usize)
}

pub(super) struct Receive(File);
impl Receive {
    #[cfg(test)]
    pub(super) fn synthetic_pair() -> (Self, File) {
        let (read, write) = pair().expect("create synthetic receive pipe");
        (Self(read), write)
    }
}
impl Read for Receive {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = available(self.0.as_raw_handle())?.min(buf.len());
        if n == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.0.read(&mut buf[..n])
    }
}
pub(super) struct SendPipe {
    tx: Option<mpsc::SyncSender<Vec<u8>>>,
    writer_thread: Option<thread::JoinHandle<()>>,
}

impl SendPipe {
    #[cfg(test)]
    pub(super) fn from_sync_sender(tx: Option<mpsc::SyncSender<Vec<u8>>>) -> Self {
        Self {
            tx,
            writer_thread: None,
        }
    }

    pub(super) fn close_sender(&mut self) {
        self.tx.take();
    }

    pub(super) fn close_and_join(&mut self) -> bool {
        self.tx.take();
        match self.writer_thread.take() {
            Some(handle) => handle.join().is_ok(),
            None => true,
        }
    }
}

impl Drop for SendPipe {
    fn drop(&mut self) {
        let _ = self.close_and_join();
    }
}

impl Write for SendPipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some(tx) = self.tx.as_ref() else {
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        let data = &buf[..buf.len().min(16384)];
        match tx.try_send(data.to_owned()) {
            Ok(()) => Ok(data.len()),
            Err(mpsc::TrySendError::Full(_)) => Err(io::ErrorKind::WouldBlock.into()),
            Err(_) => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) struct Guard {
    channel: std::sync::Arc<std::sync::Mutex<Option<File>>>,
    child: Option<Child>,
    worker_exit: Option<Result<i32, String>>,
    pub(super) profile: PathBuf,
    pub(super) profile_identity: Option<ProfileIdentity>,
    pub(super) pid: u32,
}

pub(super) struct GuardLaunchError {
    pub(super) io: io::Error,
    pub(super) guard: Option<Guard>,
    pub(super) send: Option<SendPipe>,
}

impl Guard {
    pub(super) fn channel_killer(&self) -> std::sync::Arc<std::sync::Mutex<Option<File>>> {
        self.channel.clone()
    }

    pub(super) fn launch(
        handshake: LaunchHandshake,
        on_worker_pid: impl FnOnce(u32),
    ) -> Result<(Self, SendPipe, Receive), Box<GuardLaunchError>> {
        let pre_err = |io| {
            Box::new(GuardLaunchError {
                io,
                guard: None,
                send: None,
            })
        };
        let (input, mut writer) = pair().map_err(pre_err)?;
        let (read, output) = pair().map_err(pre_err)?;
        let (control, mut channel) = pair().map_err(pre_err)?;
        // Spawn the CDP writer thread BEFORE launching the worker/Chrome process so
        // thread-spawn failure can never leave an unverified post-spawn Chrome (`P0-01`/`P0-02`).
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(4);
        let writer_thread = thread::Builder::new()
            .name("chrome-pipe-writer".into())
            .spawn(move || {
                for bytes in rx {
                    if writer.write_all(&bytes).is_err() {
                        break;
                    }
                }
            })
            .map_err(pre_err)?;
        let send = SendPipe {
            tx: Some(tx),
            writer_thread: Some(writer_thread),
        };

        let mut command = Command::new(std::env::current_exe().map_err(pre_err)?);
        #[cfg(not(test))]
        command.arg(MODE);
        #[cfg(test)]
        command.args(["--exact", MODE, "--ignored"]);
        let child = command
            .env_clear()
            .env("SystemRoot", launch::windows().map_err(pre_err)?)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::from(control))
            .stderr(Stdio::from(input))
            .stdout(Stdio::from(output))
            .spawn()
            .map_err(pre_err)?;
        on_worker_pid(child.id());

        let write_res = channel.write_all(&handshake.encode());
        let mut guard = Self {
            channel: std::sync::Arc::new(std::sync::Mutex::new(Some(channel))),
            child: Some(child),
            worker_exit: None,
            profile: PathBuf::new(),
            profile_identity: None,
            pid: 0,
        };
        if let Err(io) = write_res {
            return Err(Box::new(GuardLaunchError {
                io,
                guard: Some(guard),
                send: Some(send),
            }));
        }
        let mut receive = Receive(read);
        // The acknowledgment precedes resumption of Chrome's primary thread,
        // so no debugger bytes can be mistaken for the supervisor's reply.
        let until = Instant::now() + Duration::from_secs(4);
        let mut reply = Vec::new();
        loop {
            if Instant::now() >= until || reply.len() > 2048 || !guard.alive() {
                return Err(Box::new(GuardLaunchError {
                    io: refused(),
                    guard: Some(guard),
                    send: Some(send),
                }));
            }
            match available(receive.0.as_raw_handle()) {
                Ok(0) => thread::sleep(Duration::from_millis(5)),
                Ok(n) => {
                    // A CDP event can follow immediately after the marker.
                    // Consume only the handshake, never the first CDP frame.
                    for _ in 0..n.min(2049 - reply.len()) {
                        let mut byte = [0u8; 1];
                        if let Err(io) = receive.0.read_exact(&mut byte) {
                            return Err(Box::new(GuardLaunchError {
                                io,
                                guard: Some(guard),
                                send: Some(send),
                            }));
                        }
                        reply.push(byte[0]);
                        if byte[0] == 0 {
                            break;
                        }
                    }
                    if reply.ends_with(b"\0") {
                        break;
                    }
                }
                Err(io) => {
                    return Err(Box::new(GuardLaunchError {
                        io,
                        guard: Some(guard),
                        send: Some(send),
                    }));
                }
            }
        }
        reply.pop();
        let Some(ack) = WorkerAck::parse_frame(&reply) else {
            return Err(Box::new(GuardLaunchError {
                io: refused(),
                guard: Some(guard),
                send: Some(send),
            }));
        };
        guard.pid = ack.chrome_pid;
        guard.profile_identity = ProfileIdentity::capture(&ack.profile_dir);
        guard.profile = ack.profile_dir;
        Ok((guard, send, receive))
    }
    pub(super) fn alive(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }
    /// Close the supervisor control channel so the worker terminates Chrome's Job
    /// Object and cleans up the ephemeral profile directory.
    pub(super) fn signal_shutdown(&mut self) {
        drop(
            self.channel
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take(),
        );
    }
    /// Wait for the supervisor worker to confirm completion AND verify Chrome PID
    /// termination (`P1-01`). Preserves independent `worker_completed` evidence and
    /// retains any timed-out worker `Child` handle for `retry_pending_cleanup`.
    pub(super) fn wait_process_exited(
        &mut self,
    ) -> (bool, bool, Option<PendingWorkerHandle>, Option<String>) {
        self.signal_shutdown();
        let mut retained_worker: Option<PendingWorkerHandle> = None;
        if let Some(mut child) = self.child.take() {
            let until = Instant::now() + Duration::from_millis(4500);
            let outcome = loop {
                match child.try_wait() {
                    Ok(Some(status)) => match status.code() {
                        Some(code) => break Ok(code),
                        None => {
                            break Err("浏览器守护进程退出码缺失，无法确认清理完成".into());
                        }
                    },
                    Ok(None) if Instant::now() < until => {
                        thread::sleep(Duration::from_millis(15));
                    }
                    Ok(None) => {
                        retained_worker =
                            Some(std::sync::Arc::new(std::sync::Mutex::new(Some(child))));
                        break Err("等待浏览器守护进程退出超时".into());
                    }
                    Err(e) => {
                        retained_worker =
                            Some(std::sync::Arc::new(std::sync::Mutex::new(Some(child))));
                        break Err(format!("等待浏览器守护进程退出失败: {e}"));
                    }
                }
            };
            self.worker_exit = Some(outcome);
        }

        let has_verified_identity =
            self.pid > 1 && !self.profile.as_os_str().is_empty() && self.profile_identity.is_some();
        let worker_completed = match self.worker_exit.as_ref() {
            Some(Ok(0)) | Some(Ok(WORKER_EXIT_PRE_SPAWN_FAILED)) => true,
            // Only count `WORKER_EXIT_CLEANUP_FAILED` as worker-completed when
            // `WorkerAck` delivered both Chrome PID and pinned ProfileIdentity
            // so parent can independently verify both on retry (`P0 #2`).
            Some(Ok(code)) if *code == WORKER_EXIT_CLEANUP_FAILED => has_verified_identity,
            _ => false,
        };
        let worker_reason = match self.worker_exit.as_ref() {
            Some(Ok(0)) | Some(Ok(WORKER_EXIT_PRE_SPAWN_FAILED)) => None,
            Some(Ok(code)) if *code == WORKER_EXIT_CLEANUP_FAILED => {
                if has_verified_identity {
                    Some("浏览器守护进程报告临时目录清理失败 (CleanupFailed)".into())
                } else {
                    Some(
                        "缺少启动回执（PID/Profile 未知）且守护进程报告清理失败 (CleanupFailed)"
                            .into(),
                    )
                }
            }
            Some(Ok(code)) => Some(format!("浏览器守护进程异常退出 (code={code})")),
            Some(Err(err)) => Some(err.clone()),
            None => Some("浏览器守护进程状态缺失，无法确认退出结果".into()),
        };

        let (chrome_exited, chrome_reason) = if self.pid <= 1 {
            // Without `WorkerAck`, Chrome exit is ONLY confirmed if worker exited
            // with `0` or `WORKER_EXIT_PRE_SPAWN_FAILED` (never `CleanupFailed` — `P0 #2`).
            let confirmed_no_chrome = matches!(
                self.worker_exit.as_ref(),
                Some(Ok(0)) | Some(Ok(WORKER_EXIT_PRE_SPAWN_FAILED))
            );
            (
                confirmed_no_chrome,
                if confirmed_no_chrome {
                    None
                } else {
                    Some("未收到启动回执，无法确认 Chrome 进程已退出".into())
                },
            )
        } else {
            let mut exit_state = check_process_exited(self.pid);
            if matches!(exit_state, ProcessExitState::StillRunning) {
                let grace = Instant::now() + Duration::from_millis(500);
                while Instant::now() < grace {
                    thread::sleep(Duration::from_millis(10));
                    exit_state = check_process_exited(self.pid);
                    if !matches!(exit_state, ProcessExitState::StillRunning) {
                        break;
                    }
                }
            }
            match exit_state {
                ProcessExitState::Exited => (true, None),
                ProcessExitState::StillRunning => (
                    false,
                    Some(format!("Chrome 进程 (PID {}) 未在超时内退出", self.pid)),
                ),
                ProcessExitState::Unknown(err) => (
                    false,
                    Some(format!(
                        "无法确认 Chrome 进程 (PID {}) 已退出: {err}",
                        self.pid
                    )),
                ),
            }
        };

        (
            chrome_exited,
            worker_completed,
            retained_worker,
            chrome_reason.or(worker_reason),
        )
    }

    /// Final parent-side fallible verification that the ephemeral profile directory
    /// is completely absent (`P0 #2`, `P1-01`, `P1-02`).
    pub(super) fn verify_profile_absent(&self) -> (bool, Option<String>) {
        if self.profile.as_os_str().is_empty() {
            let confirmed_clean = matches!(
                self.worker_exit.as_ref(),
                Some(Ok(0)) | Some(Ok(WORKER_EXIT_PRE_SPAWN_FAILED))
            );
            return if confirmed_clean {
                (true, None)
            } else {
                (
                    false,
                    Some("未收到启动回执，无法确认临时 Profile 目录已删除".into()),
                )
            };
        }
        match path_definitely_absent(&self.profile) {
            Ok(true) => (true, None),
            Ok(false) => (
                false,
                Some(format!(
                    "临时 Profile 目录仍存在 ({})",
                    self.profile.display()
                )),
            ),
            Err(e) => (false, Some(e)),
        }
    }

    #[cfg(test)]
    pub(super) fn dummy_for_test() -> Self {
        Self {
            channel: std::sync::Arc::new(std::sync::Mutex::new(None)),
            child: None,
            worker_exit: Some(Ok(0)),
            profile: PathBuf::new(),
            profile_identity: None,
            pid: 0,
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        drop(
            self.channel
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take(),
        );
        let until = Instant::now() + Duration::from_millis(1200);
        while self.alive() && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
        }
        if let Some(mut child) = self.child.take()
            && matches!(child.try_wait(), Ok(None))
        {
            let _ = thread::Builder::new()
                .name("browser-cleanup".into())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
    }
}

fn parent_id() -> io::Result<u32> {
    // SAFETY: take a read-only snapshot and stop as soon as our own process
    // entry is found. No other entry's image or arguments are consulted.
    unsafe {
        let h = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if h == INVALID_HANDLE_VALUE {
            return Err(refused());
        }
        let snapshot = OwnedHandle::from_raw_handle(h);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let h = snapshot.as_raw_handle();
        let mut ok = Process32FirstW(h, &mut entry);
        while ok != 0 {
            if entry.th32ProcessID == std::process::id() {
                return Ok(entry.th32ParentProcessID);
            }
            ok = Process32NextW(h, &mut entry);
        }
    }
    Err(refused())
}

fn authenticate(handles: [HANDLE; 3]) -> io::Result<OwnedHandle> {
    let pid = parent_id()?;
    if pid <= 1 || handles[0] == handles[1] || handles[1] == handles[2] || handles[0] == handles[2]
    {
        return Err(refused());
    }
    // SAFETY: the handles are borrowed standard streams. Both endpoints
    // of every anonymous pipe must have been created by the same live
    // parent. Open only its query/synchronization handle, never write access.
    unsafe {
        for pipe in handles {
            let (mut client, mut server) = (0, 0);
            if GetNamedPipeServerProcessId(pipe, &mut server) == 0
                || GetNamedPipeClientProcessId(pipe, &mut client) == 0
                || client != pid
                || server != pid
            {
                return Err(refused());
            }
        }
        let h = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        );
        if h.is_null() {
            return Err(refused());
        }
        let parent = OwnedHandle::from_raw_handle(h);
        let mut name = vec![0u16; 32768];
        let mut n = name.len() as u32;
        if QueryFullProcessImageNameW(h, 0, name.as_mut_ptr(), &mut n) == 0
            || n as usize >= name.len()
            || Path::new(&OsString::from_wide(&name[..n as usize])).canonicalize()?
                != std::env::current_exe()?.canonicalize()?
            || WaitForSingleObject(h, 0) != WAIT_TIMEOUT
        {
            return Err(refused());
        }
        Ok(parent)
    }
}

fn worker() -> i32 {
    // SAFETY: borrowed process standard handles only. Never accept an input
    // path, PID or handle number from the command line or environment.
    let [channel, input, output] = unsafe {
        [
            GetStdHandle(STD_INPUT_HANDLE),
            GetStdHandle(STD_ERROR_HANDLE),
            GetStdHandle(STD_OUTPUT_HANDLE),
        ]
    };
    // Unauthenticated invocation without parent pipes MUST exit 1.
    let Ok(parent) = authenticate([channel, input, output]) else {
        return 1;
    };
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        match available(channel) {
            Ok(n) if n >= HANDSHAKE_LEN => break,
            Ok(_) if Instant::now() < until => thread::sleep(Duration::from_millis(10)),
            _ => return WORKER_EXIT_PRE_SPAWN_FAILED,
        }
    }
    let mut start = [0u8; HANDSHAKE_LEN];
    if std::io::stdin().read_exact(&mut start).is_err() {
        return WORKER_EXIT_PRE_SPAWN_FAILED;
    }
    let Some(handshake) = LaunchHandshake::decode(&start) else {
        return WORKER_EXIT_PRE_SPAWN_FAILED;
    };
    let browser = match launch::Chrome::open(input, output, handshake) {
        Ok(b) => b,
        Err(launch::OpenError::CleanPreSpawn) => return WORKER_EXIT_PRE_SPAWN_FAILED,
        Err(launch::OpenError::CleanupFailed) => return WORKER_EXIT_CLEANUP_FAILED,
    };
    while browser.alive() && matches!(available(channel),Ok(0))
        // SAFETY: held parent handle supports synchronization.
        && unsafe{WaitForSingleObject(parent.as_raw_handle(),50)}==WAIT_TIMEOUT
    {}
    if browser.shutdown_and_cleanup().is_ok() {
        0
    } else {
        WORKER_EXIT_CLEANUP_FAILED
    }
}
