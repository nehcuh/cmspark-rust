//! Chrome survives an ungraceful disconnect on macOS. A second copy of this
//! executable owns Chrome and its temporary directory. Its only control
//! channel is an anonymous socket, whose EOF also covers a killed UI process.
//! Chrome DevTools messages travel directly between the UI and Chrome.
use std::{
    fs::Permissions,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{fs::PermissionsExt, net::UnixStream, process::CommandExt},
    },
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::{image, peer};

use crate::browser::handshake::{
    HANDSHAKE_LEN, LaunchHandshake, PendingWorkerHandle, ProcessExitState, ProfileIdentity,
    WORKER_EXIT_CLEANUP_FAILED, WORKER_EXIT_PRE_SPAWN_FAILED, WorkerAck, check_process_exited,
    path_definitely_absent,
};
#[cfg(target_os = "macos")]
const CHROME: &str = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
#[cfg(not(test))]
const MODE: &str = "--cmspark-private-browser-worker";
#[cfg(test)]
const MODE: &str = "browser::worker::internal_worker";

/// Must run before desktop initialization. No other arguments or environment
/// variables confer access. The worker never takes a path, URL, or PID from IPC.
pub fn run_worker_if_requested() {
    if std::env::args_os().nth(1).is_some_and(|s| s == MODE) {
        std::process::exit(worker_exit_code());
    }
}

#[cfg(test)]
#[test]
#[ignore = "internal entry point for the private browser subprocess"]
fn internal_worker() {
    if std::env::args_os().nth(2).is_some_and(|s| s == MODE) {
        std::process::exit(worker_exit_code());
    }
}

fn worker_exit_code() -> i32 {
    run()
}

// Keep the sources clear of descriptors 3/4 and avoid taking ownership of
// descriptors supplied to a process that only claims to be the worker.
fn duplicate(fd: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: fcntl checks validity and returns a new owned descriptor.
    let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 5) };
    if copy < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: no other owner has been given the newly allocated descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

fn connect(command: &mut Command, input: OwnedFd, output: OwnedFd) {
    // SAFETY: the child closure owns the sources. dup2 is async-signal-safe,
    // only changes descriptors in the new process and clears close-on-exec.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(input.as_raw_fd(), 3) < 0 || libc::dup2(output.as_raw_fd(), 4) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(target_os = "macos")]
fn image(pid: libc::pid_t) -> io::Result<Vec<u8>> {
    let mut path = vec![0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the writable buffer is exactly the size supplied to proc_pidpath.
    let n = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    if n <= 0 {
        return Err(io::Error::last_os_error());
    }
    path.truncate(n as usize);
    Ok(path)
}

#[cfg(target_os = "macos")]
fn peer(fd: RawFd, parent: libc::pid_t) -> io::Result<OwnedFd> {
    let fd = duplicate(fd)?;
    let mut pid: libc::pid_t = 0;
    let mut size = size_of_val(&pid) as libc::socklen_t;
    // SAFETY: LOCAL_PEERPID returns a pid_t into this bounded buffer and
    // rejects non-local descriptors. All three peers must be the parent.
    let rc = unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &mut size,
        )
    };
    if rc != 0 || pid != parent || size as usize != size_of_val(&pid) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(fd)
}

fn chrome() -> io::Result<&'static str> {
    #[cfg(target_os = "macos")]
    return std::path::Path::new(CHROME)
        .is_file()
        .then_some(CHROME)
        .ok_or_else(|| io::ErrorKind::NotFound.into());
    #[cfg(target_os = "linux")]
    return linux::chrome();
}

fn run() -> i32 {
    // SAFETY: getppid does not take arguments or access user pointers.
    let parent = unsafe { libc::getppid() };
    let Ok(parent_img) = image(parent) else {
        return 1;
    };
    let Ok(self_img) = image(std::process::id() as libc::pid_t) else {
        return 1;
    };
    if parent <= 1 || parent_img != self_img {
        return 1;
    }
    let (Ok(c_fd), Ok(input), Ok(output)) = (peer(0, parent), peer(3, parent), peer(4, parent))
    else {
        return 1;
    };
    let mut channel = UnixStream::from(c_fd);
    if channel
        .set_read_timeout(Some(Duration::from_secs(2)))
        .is_err()
    {
        return WORKER_EXIT_PRE_SPAWN_FAILED;
    }
    let mut start = [0u8; HANDSHAKE_LEN];
    if channel.read_exact(&mut start).is_err() {
        return WORKER_EXIT_PRE_SPAWN_FAILED;
    }
    let Some(handshake) = LaunchHandshake::decode(&start) else {
        return WORKER_EXIT_PRE_SPAWN_FAILED;
    };
    if channel
        .set_read_timeout(Some(Duration::from_millis(100)))
        .is_err()
    {
        return WORKER_EXIT_PRE_SPAWN_FAILED;
    }
    let Ok(chrome_bin) = chrome() else {
        return WORKER_EXIT_PRE_SPAWN_FAILED;
    };
    let Ok(profile) = tempfile::Builder::new()
        .prefix(handshake.profile.profile_prefix())
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
    else {
        return WORKER_EXIT_PRE_SPAWN_FAILED;
    };
    let cleanup_pre_spawn = |profile: tempfile::TempDir| -> i32 {
        let p = profile.path().to_path_buf();
        if profile.close().is_ok() && matches!(path_definitely_absent(&p), Ok(true)) {
            WORKER_EXIT_PRE_SPAWN_FAILED
        } else {
            WORKER_EXIT_CLEANUP_FAILED
        }
    };
    // Keep `--user-data-dir` and isolated `HOME`/`XDG_*` in sibling directories
    // so Chrome 136+ never mistakes `--user-data-dir` for an ancestor of the
    // default user-data directory.
    let user_data_dir = profile.path().join("profile");
    let env_dir = profile.path().join("env");
    if std::fs::create_dir(&user_data_dir).is_err() || std::fs::create_dir(&env_dir).is_err() {
        return cleanup_pre_spawn(profile);
    }
    let mut directory = std::ffi::OsString::from("--user-data-dir=");
    directory.push(&user_data_dir);
    let mut command = Command::new(chrome_bin);
    command
        .arg(directory)
        .arg("--remote-debugging-pipe")
        .arg("--use-mock-keychain")
        .args(super::FLAGS)
        .args(handshake.extra_chrome_flags())
        .env_clear()
        .env("HOME", &env_dir)
        .env("TMPDIR", &env_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "linux")]
    if linux::configure(
        &mut command,
        &env_dir,
        handshake.profile.is_headless_isolated(),
    )
    .is_err()
    {
        return cleanup_pre_spawn(profile);
    }
    connect(&mut command, input, output);
    let Ok(mut child) = command.spawn() else {
        return cleanup_pre_spawn(profile);
    };
    let ack = WorkerAck::format_frame(child.id(), profile.path());
    let ack_ok = channel.write_all(ack.as_bytes()).is_ok() && channel.flush().is_ok();
    // No fallible early returns once Chrome has started. Positively verify
    // Chrome exit before removing the profile or returning a clean exit code.
    let mut chrome_confirmed_exited = false;
    if ack_ok {
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    chrome_confirmed_exited = true;
                    break;
                }
                Ok(None) => {}
                Err(_) => break,
            }
            match channel.read(&mut [0]) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                _ => break,
            }
        }
    }
    if !chrome_confirmed_exited {
        if exited(&mut child, Duration::from_millis(650)) {
            chrome_confirmed_exited = true;
        } else {
            let kill_res = child.kill();
            // Always bound reaping (never an unbounded `child.wait()`) and only
            // accept positive `Ok(Some(_))` exit confirmation (`P1 #2`).
            let wait_budget = match kill_res {
                Ok(()) => Duration::from_secs(3),
                Err(ref e) if e.kind() == io::ErrorKind::InvalidInput => Duration::from_secs(2),
                Err(_) => Duration::from_secs(1),
            };
            if exited(&mut child, wait_budget) {
                chrome_confirmed_exited = true;
            }
        }
    }
    if !chrome_confirmed_exited {
        // Preserve the ephemeral profile directory whenever Chrome exit is
        // unconfirmed so teardown never removes a live profile (`P1 #2`).
        let _ = profile.keep();
        return WORKER_EXIT_CLEANUP_FAILED;
    }
    let profile_path = profile.path().to_path_buf();
    let profile_removed =
        profile.close().is_ok() && matches!(path_definitely_absent(&profile_path), Ok(true));
    if profile_removed {
        if ack_ok {
            0
        } else {
            WORKER_EXIT_PRE_SPAWN_FAILED
        }
    } else {
        WORKER_EXIT_CLEANUP_FAILED
    }
}

fn exited(child: &mut Child, timeout: Duration) -> bool {
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

pub(super) struct Guard {
    channel: std::sync::Arc<std::sync::Mutex<Option<UnixStream>>>,
    child: Option<Child>,
    worker_exit: Option<Result<i32, String>>,
    pub(super) profile: std::path::PathBuf,
    pub(super) profile_identity: Option<ProfileIdentity>,
    pub(super) pid: u32,
}

pub(super) struct GuardLaunchError {
    pub(super) io: io::Error,
    pub(super) guard: Option<Guard>,
}

impl Guard {
    pub(super) fn channel_killer(&self) -> std::sync::Arc<std::sync::Mutex<Option<UnixStream>>> {
        self.channel.clone()
    }

    pub(super) fn launch(
        input: UnixStream,
        output: UnixStream,
        handshake: LaunchHandshake,
        on_worker_pid: impl FnOnce(u32),
    ) -> Result<Self, Box<GuardLaunchError>> {
        let pre_err = |io| Box::new(GuardLaunchError { io, guard: None });
        chrome().map_err(pre_err)?;
        let (channel, control) = UnixStream::pair().map_err(pre_err)?;
        let mut command = Command::new(std::env::current_exe().map_err(pre_err)?);
        #[cfg(not(test))]
        command.arg(MODE);
        #[cfg(test)]
        command.args(["--exact", MODE, "--ignored"]);
        command
            .env_clear()
            .stdin(Stdio::from(OwnedFd::from(control)))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(target_os = "linux")]
        if !handshake.profile.is_headless_isolated() {
            linux::display(&mut command).map_err(pre_err)?;
        }
        connect(
            &mut command,
            duplicate(input.as_raw_fd()).map_err(pre_err)?,
            duplicate(output.as_raw_fd()).map_err(pre_err)?,
        );
        let child = command.spawn().map_err(pre_err)?;
        on_worker_pid(child.id());
        let mut guard = Self {
            child: Some(child),
            channel: std::sync::Arc::new(std::sync::Mutex::new(Some(channel))),
            worker_exit: None,
            profile: std::path::PathBuf::new(),
            profile_identity: None,
            pid: 0,
        };
        let ack_res: io::Result<WorkerAck> = (|| {
            let mut ch = guard.channel.lock().unwrap_or_else(|e| e.into_inner());
            let stream = ch.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
            stream.write_all(&handshake.encode())?;
            stream.set_read_timeout(Some(Duration::from_secs(4)))?;
            let mut raw = Vec::new();
            let mut byte = [0u8; 1];
            loop {
                if raw.len() > 2048 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                stream.read_exact(&mut byte)?;
                if byte[0] == 0 {
                    break;
                }
                raw.push(byte[0]);
            }
            WorkerAck::parse_frame(&raw).ok_or_else(|| io::ErrorKind::InvalidData.into())
        })();
        match ack_res {
            Ok(ack) => {
                guard.profile_identity = ProfileIdentity::capture(&ack.profile_dir);
                guard.profile = ack.profile_dir;
                guard.pid = ack.chrome_pid;
                Ok(guard)
            }
            Err(io) => Err(Box::new(GuardLaunchError {
                io,
                guard: Some(guard),
            })),
        }
    }

    pub(super) fn alive(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    pub(super) fn signal_shutdown(&mut self) {
        if let Some(ch) = self
            .channel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = ch.shutdown(std::net::Shutdown::Both);
        }
    }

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
                            break Err("浏览器守护进程被信号终止，无法确认清理完成".into());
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
            profile: std::path::PathBuf::new(),
            profile_identity: None,
            pid: 0,
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(ch) = self
            .channel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = ch.shutdown(std::net::Shutdown::Both);
        }
        if let Some(mut child) = self.child.take()
            && !exited(&mut child, Duration::from_millis(1100))
        {
            // Never kill the owner while it may still be cleaning up Chrome.
            let _ = thread::Builder::new()
                .name("browser-cleanup".into())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
    }
}
