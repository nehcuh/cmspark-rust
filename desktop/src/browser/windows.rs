//! A separate copy of this executable supervises a single private Chrome job.
//! The worker authenticates its parent before creating a profile. Chrome
//! inherits only the two CDP handles, never the lifetime/control channel.
#[path = "windows/launch.rs"]
mod launch;
#[path = "windows/protection.rs"]
mod protection;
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
const START: &[u8; 8] = b"CMS-BR01";
#[cfg(not(test))]
const MODE: &str = "--cmspark-private-browser-worker";
#[cfg(test)]
const MODE: &str = "browser::worker::internal_worker";

pub fn run_worker_if_requested() {
    if std::env::args_os().nth(1).is_some_and(|s| s == MODE) {
        std::process::exit(i32::from(worker().is_err()));
    }
}

#[cfg(test)]
#[test]
#[ignore = "private worker entry"]
fn internal_worker() {
    if std::env::args_os().nth(2).is_some_and(|s| s == MODE) {
        std::process::exit(i32::from(worker().is_err()));
    }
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
impl Read for Receive {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = available(self.0.as_raw_handle())?.min(buf.len());
        if n == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.0.read(&mut buf[..n])
    }
}
pub(super) struct SendPipe(mpsc::SyncSender<Vec<u8>>);
impl Write for SendPipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let data = &buf[..buf.len().min(16384)];
        match self.0.try_send(data.to_owned()) {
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
    channel: Option<File>,
    child: Option<Child>,
    #[cfg(test)]
    pub(super) profile: PathBuf,
    #[cfg(test)]
    pub(super) pid: u32,
}

impl Guard {
    pub(super) fn launch() -> io::Result<(Self, SendPipe, Receive)> {
        let (input, mut writer) = pair()?;
        let (read, output) = pair()?;
        let (control, mut channel) = pair()?;
        let mut command = Command::new(std::env::current_exe()?);
        #[cfg(not(test))]
        command.arg(MODE);
        #[cfg(test)]
        command.args(["--exact", MODE, "--ignored"]);
        let child = command
            .env_clear()
            .env("SystemRoot", launch::windows()?)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::from(control))
            .stderr(Stdio::from(input))
            .stdout(Stdio::from(output))
            .spawn()?;
        channel.write_all(START)?;
        let mut guard = Self {
            channel: Some(channel),
            child: Some(child),
            #[cfg(test)]
            profile: PathBuf::new(),
            #[cfg(test)]
            pid: 0,
        };
        let mut receive = Receive(read);
        // The acknowledgment precedes resumption of Chrome's primary thread,
        // so no debugger bytes can be mistaken for the supervisor's reply.
        let until = Instant::now() + Duration::from_secs(4);
        let mut reply = Vec::new();
        loop {
            if Instant::now() >= until || reply.len() > 2048 || !guard.alive() {
                return Err(refused());
            }
            match available(receive.0.as_raw_handle())? {
                0 => thread::sleep(Duration::from_millis(5)),
                n => {
                    // A CDP event can follow immediately after the marker.
                    // Consume only the handshake, never the first CDP frame.
                    for _ in 0..n.min(2049 - reply.len()) {
                        let mut byte = [0u8; 1];
                        receive.0.read_exact(&mut byte)?;
                        reply.push(byte[0]);
                        if byte[0] == 0 {
                            break;
                        }
                    }
                    if reply.ends_with(b"\0") {
                        break;
                    }
                }
            }
        }
        reply.pop();
        #[cfg(not(test))]
        if reply != START {
            return Err(refused());
        }
        #[cfg(test)]
        {
            let (pid, path) = std::str::from_utf8(&reply)
                .map_err(|_| refused())?
                .rsplit_once("CMS-BR01:")
                .ok_or_else(refused)?
                .1
                .split_once(' ')
                .ok_or_else(refused)?;
            guard.pid = pid.parse().map_err(|_| refused())?;
            guard.profile = PathBuf::from(path);
        }
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
        thread::Builder::new()
            .name("chrome-pipe-writer".into())
            .spawn(move || {
                for bytes in rx {
                    if writer.write_all(&bytes).is_err() {
                        break;
                    }
                }
            })?;
        Ok((guard, SendPipe(tx), receive))
    }
    pub(super) fn alive(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        drop(self.channel.take());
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

fn worker() -> io::Result<()> {
    // SAFETY: borrowed process standard handles only. Never accept an input
    // path, PID or handle number from the command line or environment.
    let [channel, input, output] = unsafe {
        [
            GetStdHandle(STD_INPUT_HANDLE),
            GetStdHandle(STD_ERROR_HANDLE),
            GetStdHandle(STD_OUTPUT_HANDLE),
        ]
    };
    let parent = authenticate([channel, input, output])?;
    let until = Instant::now() + Duration::from_secs(2);
    while available(channel)? < START.len() {
        if Instant::now() >= until {
            return Err(refused());
        }
        thread::sleep(Duration::from_millis(10));
    }
    let mut start = [0; START.len()];
    std::io::stdin().read_exact(&mut start)?;
    if &start != START {
        return Err(refused());
    }
    let browser = launch::Chrome::open(input, output)?;
    while browser.alive() && matches!(available(channel),Ok(0))
        // SAFETY: held parent handle supports synchronization.
        && unsafe{WaitForSingleObject(parent.as_raw_handle(),50)}==WAIT_TIMEOUT
    {}
    drop(browser);
    Ok(())
}
