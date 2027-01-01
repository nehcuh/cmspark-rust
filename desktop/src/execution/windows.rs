//! Launch an explicitly selected native executable in a private Windows job.
//! The primary thread cannot execute before assignment. No batch interpreter,
//! PATH search, detached process fallback or inherited credentials.
use super::*;
use crate::library::directory::{self, Root};
use std::{
    ffi::OsString,
    fs::File,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::{ChildExt, CommandExt},
    },
    sync::{Arc, mpsc},
};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        JobObjects::*,
        SystemInformation::GetWindowsDirectoryW,
        Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED, ResumeThread, WaitForSingleObject},
    },
};
pub(super) const INVALID_EXE: &str =
    "无法使用所选程序。请选择本机固定磁盘上的 .exe 文件，不支持链接、批处理或网络盘。";
pub(super) const INVALID_ROOT: &str =
    "无法打开工作目录。请选择本机固定磁盘上的项目文件夹，不支持链接或网络盘。";
pub(crate) const PROTECTED_ROOT: &str =
    "这个工作目录受保护。请改选普通项目文件夹，避开 AppData、node_modules、系统目录和用户主目录。";
pub(super) struct Scope {
    _cwd: Root,
    _parents: Root,
    _exe: File,
}

// Check local components before canonicalization can contact a UNC share.
fn executable(path: &Path) -> Result<File> {
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    {
        return Err(INVALID_EXE.into());
    }
    directory::selected(path, false).map_err(|_| INVALID_EXE.into())
}
pub(super) fn preflight(exe: &Path, root: &Path) -> Result<()> {
    let _cwd = Root::open(root).map_err(|_| INVALID_ROOT)?;
    executable(exe)?;
    Ok(())
}
pub(super) fn identity(path: &Path, dir: bool) -> Result<Identity> {
    if dir {
        if policy::root(path).is_none() {
            return Err(PROTECTED_ROOT.into());
        }
        let (dev, ino) = Root::open(path).map_err(|_| CHANGED)?.id();
        return Ok(Identity {
            dev,
            ino,
            stamp: None,
        });
    }
    let proof = directory::stamp(&executable(path)?).map_err(|_| CHANGED)?;
    let (dev, ino) = proof.id;
    Ok(Identity {
        dev,
        ino,
        stamp: Some((proof.changed, proof.modified, proof.size)),
    })
}
#[cfg(test)]
#[test]
fn preview_identifies_which_selection_needs_to_change() {
    let project = super::fixture_project();
    let protected = project.path().join("AppData").join("sample work");
    std::fs::create_dir_all(&protected).unwrap();
    let program = std::env::current_exe().unwrap();
    assert_eq!(
        identity(&protected, true).unwrap_err().to_string(),
        PROTECTED_ROOT
    );
    assert_eq!(
        preflight(&program, &project.path().join("missing"))
            .unwrap_err()
            .to_string(),
        INVALID_ROOT
    );
    assert_eq!(
        preflight(&project.path().join("npm.cmd"), project.path())
            .unwrap_err()
            .to_string(),
        INVALID_EXE
    );
    preflight(&program, project.path()).unwrap();
}
impl Program {
    pub(super) fn directory(&self) -> Result<Scope> {
        let pins = Scope {
            _cwd: Root::open(&self.root).map_err(|_| CHANGED)?,
            _parents: Root::open(self.exe.parent().ok_or(CHANGED)?).map_err(|_| CHANGED)?,
            _exe: executable(&self.exe)?,
        };
        let selected = executable(&self.selected)?;
        if directory::path(&selected).map_err(|_| CHANGED)? != self.exe
            || (identity(&self.exe, false)?, identity(&self.root, true)?) != self.before
        {
            return Err(CHANGED.into());
        }
        Ok(pins)
    }
}
pub(super) fn configure(
    p: &Program,
    cmd: &mut Command,
    _scope: &Scope,
    scratch: &Path,
) -> Result<()> {
    let mut buf = vec![0u16; 32768];
    // SAFETY: the buffer holds the advertised number of UTF-16 code units.
    let n = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return Err(BROKEN.into());
    }
    let system = PathBuf::from(OsString::from_wide(&buf[..n]));
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
        .current_dir(&p.root)
        .env("SystemRoot", &system)
        .env("PATH", system.join("System32"))
        .env("TEMP", scratch)
        .env("TMP", scratch)
        .env("USERPROFILE", scratch)
        .env("APPDATA", scratch)
        .env("LOCALAPPDATA", scratch);
    Ok(())
}
#[derive(Clone)]
pub(super) struct Group(Arc<OwnedHandle>);
impl Group {
    fn new() -> Result<Self> {
        // SAFETY: null attributes/name create a private, non-inheritable job.
        // The handle is assigned a single owner before configuring the limit.
        unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if raw.is_null() {
                return Err(BROKEN.into());
            }
            let handle = OwnedHandle::from_raw_handle(raw);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast(),
                size_of_val(&info) as u32,
            ) == 0
            {
                return Err(BROKEN.into());
            }
            Ok(Self(Arc::new(handle)))
        }
    }
    pub(super) fn stop(&self) {
        // SAFETY: only the dedicated job for this invocation is signalled.
        unsafe {
            TerminateJobObject(self.0.as_raw_handle(), 1);
        }
    }
}
pub(super) fn stop(group: &Group) {
    group.stop()
}

// A blocked OS pipe operation cannot hold up a cancellation. Readers
// backpressure at 32 KiB each. Killing the job closes the remote pipe ends.
pub(super) struct Reader(mpsc::Receiver<io::Result<Vec<u8>>>);
pub(super) type ChildStderr = Reader;
pub(super) type ChildStdout = Reader;
impl Reader {
    fn new(mut source: impl Read + Send + 'static) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel(4);
        thread::Builder::new()
            .name("tool-pipe".into())
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    let item = match source.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => Ok(buf[..n].to_vec()),
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => Err(e),
                    };
                    let failed = item.is_err();
                    if tx.send(item).is_err() || failed {
                        break;
                    }
                }
            })
            .map_err(|_| BROKEN)?;
        Ok(Self(rx))
    }
}
impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.try_recv() {
            Ok(Ok(data)) => {
                let target = buf
                    .get_mut(..data.len())
                    .ok_or(io::ErrorKind::InvalidInput)?;
                target.copy_from_slice(&data);
                Ok(data.len())
            }
            Ok(Err(e)) => Err(e),
            Err(mpsc::TryRecvError::Disconnected) => Ok(0),
            Err(mpsc::TryRecvError::Empty) => Err(io::ErrorKind::WouldBlock.into()),
        }
    }
}
impl<'a> Session<'a> {
    pub(super) fn launch(mut command: Command, stop: &'a AtomicBool) -> Result<Self> {
        let job = Group::new()?;
        let mut child = command.spawn().map_err(|_| "无法启动已确认的本机程序。")?;
        let launch = (|| -> Result<_> {
            // SAFETY: the process is suspended and both borrowed handles
            // stay live. Refuse even a single instruction outside our job.
            if unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), child.as_raw_handle()) }
                == 0
            {
                return Err("无法隔离程序进程组，已取消启动。".into());
            }
            let stdout = Reader::new(child.stdout.take().ok_or(BROKEN)?)?;
            let stderr = Reader::new(child.stderr.take().ok_or(BROKEN)?)?;
            let main = child.main_thread_handle();
            // SAFETY: the primary thread handle is borrowed from our own child.
            if stop.load(Ordering::Acquire) || unsafe { ResumeThread(main.as_raw_handle()) } != 1 {
                return Err(BROKEN.into());
            }
            Ok((stdout, stderr))
        })();
        let (stdout, stderr) = match launch {
            Ok(pair) => pair,
            Err(e) => {
                job.stop();
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        Ok(Self {
            job,
            child,
            stdout,
            stderr,
            diagnostic: Default::default(),
            output: Default::default(),
            until: Instant::now() + Duration::from_secs(180),
            stop,
            reaped: false,
            handshake: None,
            prompt_activity: None,
        })
    }
    pub(super) fn group(&self) -> Group {
        self.job.clone()
    }
    pub(super) fn exited(&self) -> Result<bool> {
        // SAFETY: borrowed handle from the running child, zero timeout.
        match unsafe { WaitForSingleObject(self.child.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(BROKEN.into()),
        }
    }
    pub(super) fn reap(&mut self) -> Result<std::process::ExitStatus> {
        self.job.stop();
        let status = self.child.wait().map_err(|_| BROKEN)?;
        self.reaped = true;
        Ok(status)
    }
    pub(super) fn write_frame(&mut self, bytes: Vec<u8>) -> Result<()> {
        self.check()?;
        let mut stdin = self.child.stdin.take().ok_or(BROKEN)?;
        let (tx, rx) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("tool-write".into())
            .spawn(move || {
                if stdin.write_all(&bytes).is_ok() {
                    let _ = tx.send(stdin);
                }
            })
            .map_err(|_| BROKEN)?;
        loop {
            self.check()?;
            self.drain_stderr();
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(stdin) => {
                    self.child.stdin = Some(stdin);
                    return Ok(());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return Err(BROKEN.into()),
            }
        }
    }
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        if !self.reaped {
            drop(self.child.stdin.take());
            self.job.stop();
            let _ = self.child.try_wait();
        }
    }
}
#[cfg(test)]
#[path = "windows/tests.rs"]
mod tests;
