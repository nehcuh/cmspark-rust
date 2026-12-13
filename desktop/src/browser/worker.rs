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

#[cfg(target_os = "macos")]
const CHROME: &str = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const START: &[u8; 8] = b"CMS-BR01";
#[cfg(not(test))]
const MODE: &str = "--cmspark-private-browser-worker";
#[cfg(test)]
const MODE: &str = "browser::worker::internal_worker";

/// Must run before desktop initialization. No other arguments or environment
/// variables confer access. The worker never takes a path, URL, or PID from IPC.
pub fn run_worker_if_requested() {
    if std::env::args_os().nth(1).is_some_and(|s| s == MODE) {
        std::process::exit(i32::from(run().is_err()));
    }
}

#[cfg(test)]
#[test]
#[ignore = "internal entry point for the private browser subprocess"]
fn internal_worker() {
    if std::env::args_os().nth(2).is_some_and(|s| s == MODE) {
        std::process::exit(i32::from(run().is_err()));
    }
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

fn run() -> io::Result<()> {
    // SAFETY: getppid does not take arguments or access user pointers.
    let parent = unsafe { libc::getppid() };
    if parent <= 1 || image(parent)? != image(std::process::id() as libc::pid_t)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut channel = UnixStream::from(peer(0, parent)?);
    let input = peer(3, parent)?;
    let output = peer(4, parent)?;
    channel.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut start = [0; START.len()];
    channel.read_exact(&mut start)?;
    if &start != START {
        return Err(io::ErrorKind::PermissionDenied.into());
    }

    channel.set_read_timeout(Some(Duration::from_millis(100)))?;
    let profile = tempfile::Builder::new()
        .prefix("cmspark-browser-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir()?;
    let mut directory = std::ffi::OsString::from("--user-data-dir=");
    directory.push(profile.path());
    let mut command = Command::new(chrome()?);
    command
        .arg(directory)
        .args([
            "--remote-debugging-pipe",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-default-apps",
            "--disable-background-networking",
            // Returning to the workbench can cover the entire Chrome window.
            // Keep occlusion from suspending it, but retain document.hidden
            // checks for minimized windows and inactive tabs.
            "--disable-backgrounding-occluded-windows",
            "--disable-component-update",
            "--disable-extensions",
            "--disable-sync",
            // Keep the disposable profile away from the user's Chrome Safe
            // Storage key. This must apply to visible windows as well.
            "--use-mock-keychain",
            "--disable-notifications",
            "--no-startup-window",
        ])
        .env_clear()
        .env("HOME", profile.path())
        .env("TMPDIR", profile.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "linux")]
    linux::configure(&mut command, profile.path())?;
    #[cfg(test)]
    command.args([
        "--headless=new",
        "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
    ]);
    connect(&mut command, input, output);
    let mut child = command.spawn()?;
    #[cfg(test)]
    {
        let _ = writeln!(channel, "{} {}", child.id(), profile.path().display());
    }
    // No fallible early returns once Chrome has started. Reap before TempDir
    // removes the profile, even on broken pipes and failed startup.
    while matches!(child.try_wait(), Ok(None)) {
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
    if !exited(&mut child, Duration::from_millis(650)) {
        let _ = child.kill();
        let _ = child.wait();
    }
    profile.close()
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
    channel: UnixStream,
    child: Option<Child>,
    #[cfg(test)]
    pub(super) profile: std::path::PathBuf,
    #[cfg(test)]
    pub(super) pid: u32,
}

impl Guard {
    pub(super) fn launch(input: UnixStream, output: UnixStream) -> io::Result<Self> {
        chrome()?;
        let (channel, control) = UnixStream::pair()?;
        let mut command = Command::new(std::env::current_exe()?);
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
        linux::display(&mut command)?;
        connect(
            &mut command,
            duplicate(input.as_raw_fd())?,
            duplicate(output.as_raw_fd())?,
        );
        let child = command.spawn()?;
        let mut guard = Self {
            child: Some(child),
            channel,
            #[cfg(test)]
            profile: std::path::PathBuf::new(),
            #[cfg(test)]
            pid: 0,
        };
        guard.channel.write_all(START)?;
        #[cfg(test)]
        {
            use std::io::BufRead;
            guard
                .channel
                .set_read_timeout(Some(Duration::from_secs(3)))?;
            let mut message = String::new();
            io::BufReader::new(&guard.channel).read_line(&mut message)?;
            let (pid, path) = message
                .trim_end()
                .split_once(' ')
                .ok_or(io::ErrorKind::InvalidData)?;
            guard.profile = path.into();
            guard.pid = pid.parse().map_err(|_| io::ErrorKind::InvalidData)?;
        }
        Ok(guard)
    }

    pub(super) fn alive(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.channel.shutdown(std::net::Shutdown::Both);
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
