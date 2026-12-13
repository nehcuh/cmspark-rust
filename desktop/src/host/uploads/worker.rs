//! Parse PDF and archive-based documents in a disposable copy of this binary.
//! No paths or command fragments are received. Inputs/outputs are bounded
//! pipes. A malformed document, timeout or cancellation never yields a prefix.
use super::{CANCELLED, INVALID, MAX_DOC, MAX_TEXT, MIB, Result, TOO_LONG, check};
use std::{
    io::{self, Read, Write},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const ARG: &str = "--cmspark-document-worker-v1";
const GATE: &str = "CMSPARK_DOCUMENT_PIPE";
const MAGIC: &[u8] = b"CMsparkDocument\x01";
const FAILED: &str = "文档解析失败，可能是格式损坏、加密或不受支持。请转换为纯文本后重试。";
const LIMITED: &str = "文档复杂度超过安全限额，请拆分或转为纯文本。";
const MEMORY: usize = 384 * MIB;
const TIME: Duration = Duration::from_secs(12);

pub(crate) fn worker_entry() {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new(ARG)) {
        return;
    }
    if std::env::args_os().count() != 2 || std::env::var(GATE).as_deref() != Ok("1") {
        std::process::exit(2);
    }
    run();
}

fn run() -> ! {
    std::panic::set_hook(Box::new(|_| {}));
    let code = match child() {
        Ok(()) => 0,
        Err(e) if e == TOO_LONG => 4,
        Err(_) => 3,
    };
    std::process::exit(code)
}

fn child() -> Result<()> {
    #[cfg(unix)]
    {
        // No core files containing document data. CPU hard cap also applies
        // if the parent exits unexpectedly.
        let cpu = libc::rlimit {
            rlim_cur: 10,
            rlim_max: 10,
        };
        let core = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: both arguments are valid limits local to this worker.
        if unsafe {
            libc::setrlimit(libc::RLIMIT_CPU, &cpu) != 0
                || libc::setrlimit(libc::RLIMIT_CORE, &core) != 0
        } {
            return Err(LIMITED.into());
        }
        #[cfg(target_os = "linux")]
        {
            let limit = libc::rlimit {
                rlim_cur: MEMORY as _,
                rlim_max: MEMORY as _,
            };
            // SAFETY: the new limit applies only to the disposable process.
            if unsafe { libc::setrlimit(libc::RLIMIT_AS, &limit) } != 0 {
                return Err(LIMITED.into());
            }
        }
    }
    let mut input = io::stdin().lock();
    let mut header = [0; MAGIC.len() + 1];
    input.read_exact(&mut header).map_err(|_| INVALID)?;
    if !header.starts_with(MAGIC) {
        return Err(INVALID.into());
    }
    let mut bytes = vec![];
    input
        .take(MAX_DOC as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.is_empty() || bytes.len() > MAX_DOC {
        return Err(INVALID.into());
    }
    let text = match header[MAGIC.len()] {
        b'p' if bytes.starts_with(b"%PDF-") => {
            pdf_extract::extract_text_from_mem(&bytes).map_err(|_| FAILED)?
        }
        b'k' if bytes.starts_with(b"PK\x03\x04") => super::document::skill_manifest(&bytes)?,
        b'y' => super::template::parse(&bytes, false)?,
        b'z' if bytes.len() <= 1024 * 1024 => super::template::parse(&bytes, true)?,
        kind @ (b'w' | b'x' | b's' | b'o') if bytes.starts_with(b"PK\x03\x04") => {
            super::document::office(kind, &bytes)?
        }
        _ => return Err(INVALID.into()),
    };
    if text.len() > MAX_TEXT {
        return Err(TOO_LONG.into());
    }
    if text.trim().is_empty() {
        return Err(FAILED.into());
    }
    let mut output = io::stdout().lock();
    output
        .write_all(MAGIC)
        .and_then(|_| output.write_all(text.as_bytes()))
        .and_then(|_| output.flush())
        .map_err(|_| FAILED.into())
}

pub(super) fn extract(kind: u8, data: &[u8], stop: &AtomicBool) -> Result<String> {
    check(stop)?;
    let exe = std::env::current_exe().map_err(|_| FAILED)?;
    let mut command = Command::new(&exe);
    command
        .env_clear()
        .env(GATE, "1")
        .current_dir(exe.parent().ok_or(FAILED)?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    #[cfg(not(test))]
    command.arg(ARG);
    #[cfg(test)]
    command.args([
        "--ignored",
        "--exact",
        "host::uploads::worker::tests::isolated_child",
        "--nocapture",
        "--quiet",
    ]);
    let mut child = command.spawn().map_err(|_| FAILED)?;
    let result = exchange(&mut child, kind, data, stop);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn exchange(child: &mut Child, kind: u8, data: &[u8], stop: &AtomicBool) -> Result<String> {
    #[cfg(windows)]
    let _job = assign_job(child)?;
    let mut input = child.stdin.take().ok_or(FAILED)?;
    let output = child.stdout.take().ok_or(FAILED)?;
    let began = Instant::now();
    let bytes = thread::scope(|scope| -> Result<Vec<u8>> {
        let io = thread::Builder::new()
            .spawn_scoped(scope, move || -> io::Result<Vec<u8>> {
                input.write_all(MAGIC)?;
                input.write_all(&[kind])?;
                input.write_all(data)?;
                drop(input);
                let mut buf = vec![];
                output.take((MAX_TEXT + 512) as u64).read_to_end(&mut buf)?;
                Ok(buf)
            })
            .map_err(|_| FAILED)?;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(status)) if status.code() == Some(4) => return Err(TOO_LONG.into()),
                Ok(Some(_)) => return Err(FAILED.into()),
                Ok(None)
                    if !stop.load(Ordering::Acquire)
                        && began.elapsed() < TIME
                        && within_memory(child) =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(if stop.load(Ordering::Acquire) {
                        CANCELLED
                    } else {
                        LIMITED
                    }
                    .into());
                }
            }
        }
        io.join().map_err(|_| FAILED)?.map_err(|_| FAILED.into())
    })?;
    check(stop)?;
    // libtest prints a short preamble before entering the isolated test.
    #[cfg(test)]
    let bytes = &bytes[bytes
        .windows(MAGIC.len())
        .position(|x| x == MAGIC)
        .ok_or(FAILED)?..];
    let text = bytes.strip_prefix(MAGIC).ok_or(FAILED)?;
    if text.is_empty() || text.len() > MAX_TEXT {
        return Err(FAILED.into());
    }
    String::from_utf8(text.to_vec()).map_err(|_| FAILED.into())
}

#[cfg(target_os = "macos")]
fn within_memory(child: &Child) -> bool {
    // macOS does not enforce RLIMIT_AS. Inspect only our still-owned child.
    let mut task = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
    // SAFETY: the result is read only on exact successful initialization.
    unsafe {
        let read = libc::proc_pidinfo(
            child.id() as i32,
            libc::PROC_PIDTASKINFO,
            0,
            task.as_mut_ptr().cast(),
            size,
        );
        // A worker may have exited since try_wait.
        if read != size {
            return io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        }
        task.assume_init().pti_resident_size <= MEMORY as u64
    }
}
#[cfg(not(target_os = "macos"))]
fn within_memory(_: &Child) -> bool {
    true
}

#[cfg(windows)]
fn assign_job(child: &Child) -> Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    // SAFETY: pointers refer to live handles and a fully initialized limits
    // structure. Hold the job until the child exits. No document bytes are
    // written before both limit setup and assignment succeed.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(LIMITED.into());
        }
        let guard = OwnedHandle::from_raw_handle(job);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        limits.ProcessMemoryLimit = MEMORY;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(job, child.as_raw_handle()) == 0
        {
            return Err(LIMITED.into());
        }
        Ok(guard)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "private pipe endpoint for isolated document fixtures"]
    fn isolated_child() {
        if std::env::var(super::GATE).as_deref() == Ok("1") {
            super::run()
        }
    }
}
