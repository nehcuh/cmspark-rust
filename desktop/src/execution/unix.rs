//! Unix process groups stay owned until the leader is reaped.
use super::*;
pub(super) use std::process::{ChildStderr, ChildStdout};
use std::{
    fs::File,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawFd,
        process::CommandExt,
    },
};
pub(super) type Scope = File;
pub(super) type Group = libc::pid_t;

pub(super) fn stop(group: &Group) {
    // SAFETY: the current program is the unreaped group leader and the
    // registration lock prevents a concurrent wait and PID reuse.
    if *group > 1 {
        unsafe {
            libc::kill(-*group, libc::SIGKILL);
        }
    }
}
pub(super) fn identity(p: &Path, directory: bool) -> Result<Identity> {
    if !p.is_absolute() || p.canonicalize().as_deref().ok() != Some(p) {
        return Err(CHANGED.into());
    }
    let m = p.symlink_metadata().map_err(|_| CHANGED)?;
    if directory {
        if !m.is_dir() || policy::root(p).is_none() {
            return Err("请选择单独的工作目录，不能选择主目录、隐藏或系统目录。".into());
        }
    } else if !m.is_file() || m.mode() & 0o111 == 0 || m.mode() & 0o6002 != 0 {
        return Err("请选择有执行权限且不可由所有人改写的普通程序。".into());
    }
    Ok(Identity {
        dev: m.dev(),
        ino: m.ino(),
        stamp: (!directory).then_some((m.ctime(), m.ctime_nsec(), m.len())),
    })
}
pub(super) fn configure(
    program: &Program,
    cmd: &mut Command,
    root: &Scope,
    _scratch: &Path,
) -> Result<()> {
    cmd.arg0(&program.selected).process_group(0).env(
        "PATH",
        "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin",
    );
    let fd = root.as_raw_fd();
    // SAFETY: the directory descriptor is owned until exec. fchdir is
    // async-signal-safe and binds the child to the reviewed directory.
    unsafe {
        cmd.pre_exec(move || {
            if libc::fchdir(fd) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }

    Ok(())
}
impl Program {
    pub(super) fn directory(&self) -> Result<File> {
        let root = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.root)
            .map_err(|_| CHANGED)?;
        let meta = root.metadata().map_err(|_| CHANGED)?;
        if (meta.dev(), meta.ino()) != (self.before.1.dev, self.before.1.ino)
            || (identity(&self.exe, false)?, identity(&self.root, true)?) != self.before
        {
            return Err(CHANGED.into());
        }
        if self.selected.canonicalize().as_ref().ok() != Some(&self.exe) {
            return Err(CHANGED.into());
        }
        Ok(root)
    }
}
fn nonblocking(fd: &impl AsRawFd) -> Result<()> {
    // SAFETY: fd belongs to a live pipe on this worker.
    let rc = unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        if flags < 0 {
            -1
        } else {
            libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK)
        }
    };
    if rc < 0 {
        Err("无法配置子进程管道".into())
    } else {
        Ok(())
    }
}
impl<'a> Session<'a> {
    pub(super) fn launch(mut cmd: Command, stop: &'a AtomicBool) -> Result<Self> {
        let mut child = cmd
            .spawn()
            .map_err(|_| "进程启动失败，请核对系统授权与程序路径。")?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let s = Self {
            stderr,
            diagnostic: Default::default(),
            child,
            stdout,
            output: Default::default(),
            until: Instant::now() + Duration::from_secs(180),
            stop,
            reaped: false,
            handshake: None,
            prompt_activity: None,
        };
        nonblocking(&s.stdout)?;
        nonblocking(&s.stderr)?;
        if let Some(tx) = &s.child.stdin {
            nonblocking(tx)?
        }
        Ok(s)
    }

    pub(super) fn group(&self) -> Group {
        self.child.id() as Group
    }
    // Observe an exited child without releasing its PID. All process-group
    // signals must precede wait(), even when the leader already exited.
    pub(super) fn exited(&self) -> Result<bool> {
        // SAFETY: waitid writes a siginfo_t for our unreaped child only.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let pid = self.child.id();
            if libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            ) == 0
            {
                Ok(info.si_pid() == pid as libc::pid_t)
            } else if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                Ok(false)
            } else {
                Err("无法核对程序的退出状态".into())
            }
        }
    }
    fn signal_group(&self, signal: libc::c_int) {
        let id = self.child.id() as libc::pid_t;
        if id > 1 && !self.reaped {
            // SAFETY: this process group was created for the unreaped leader.
            unsafe {
                libc::kill(-id, signal);
            }
        }
    }
    pub(super) fn reap(&mut self) -> Result<std::process::ExitStatus> {
        self.signal_group(libc::SIGKILL);
        let _ = self.child.kill();
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().map_err(|_| BROKEN)? {
                self.reaped = true;
                return Ok(status);
            }
            if start.elapsed() >= Duration::from_secs(1) {
                // Never block UI shutdown on an uninterruptible kernel wait.
                // Still reap our own child if the kernel releases it later.
                let pid = self.child.id() as libc::pid_t;
                self.reaped = true;
                let _ = thread::Builder::new()
                    .name("program-reaper".into())
                    .spawn(move || {
                        // SAFETY: ownership of this unreaped child is transferred once.
                        while unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) } < 0
                            && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
                        {
                        }
                    });
                return Err("程序退出等待超时，请核对相关进程。".into());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    pub(super) fn write_frame(&mut self, bytes: Vec<u8>) -> Result<()> {
        let mut remaining = &bytes[..];
        while !remaining.is_empty() {
            self.check()?;
            self.drain_stderr();
            match self.child.stdin.as_mut().ok_or(BROKEN)?.write(remaining) {
                Ok(0) => return Err(BROKEN.into()),
                Ok(n) => remaining = &remaining[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(BROKEN.into()),
            }
        }
        Ok(())
    }
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        if !self.reaped {
            drop(self.child.stdin.take());
            if matches!(self.exited(), Ok(false)) {
                self.signal_group(libc::SIGTERM);
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(100)
                    && matches!(self.exited(), Ok(false))
                {
                    thread::sleep(Duration::from_millis(5));
                }
            }
            let _ = self.reap();
        }
    }
}
