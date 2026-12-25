//! The supervisor never runs a shell. The browser starts suspended, in
//! a private job with kill-on-close, with an explicit two-handle list.
use super::*;
use crate::library::directory;
use std::os::windows::{ffi::OsStrExt, io::AsHandle};
use windows_sys::Win32::{
    Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0},
    System::{JobObjects::*, SystemInformation::GetWindowsDirectoryW, Threading::*},
};

pub(super) fn windows() -> io::Result<PathBuf> {
    let mut buf = vec![0u16; 32768];
    // SAFETY: the buffer holds exactly the advertised number of code units.
    let n = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return Err(refused());
    }
    Ok(OsString::from_wide(&buf[..n]).into())
}

pub(super) enum OpenError {
    /// Failed cleanly during startup with positively verified zero Chrome
    /// process and zero profile directory remaining (`WORKER_EXIT_PRE_SPAWN_FAILED`, `P1 #3`).
    CleanPreSpawn,
    /// Partial profile creation or rollback cleanup failed (`WORKER_EXIT_CLEANUP_FAILED`, `P1 #1`).
    CleanupFailed,
}

fn local_app_data_root() -> io::Result<PathBuf> {
    use ::windows::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
    };
    // SAFETY: Shell allocates a NUL-terminated string owned until we free
    // the result. No redirection flags, elevation or directory creation.
    let home = unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None)
            .map_err(|_| refused())?;
        let dir = PathBuf::from(OsString::from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0.cast()));
        dir
    };
    let _home = directory::Root::open(&home)?;
    Ok(home)
}

fn trusted(program: &Path) -> bool {
    let Ok(system) = windows() else {
        return false;
    };
    let Some(drive) = system.parent() else {
        return false;
    };
    ["Program Files", "Program Files (x86)"]
        .into_iter()
        .any(|dir| {
            let expected = drive
                .join(dir)
                .join(r"Google\Chrome\Application\chrome.exe");
            expected.as_os_str() == program.as_os_str()
        })
}

struct Installation {
    path: PathBuf,
    _pin: directory::Root,
    _file: File,
}

impl Installation {
    fn open() -> io::Result<Self> {
        let system = windows()?;
        let drive = system.parent().ok_or_else(refused)?;
        for dir in ["Program Files", "Program Files (x86)"] {
            let path = drive
                .join(dir)
                .join(r"Google\Chrome\Application\chrome.exe");
            if !trusted(&path) {
                return Err(refused());
            }
            let Some(parent) = path.parent() else {
                return Err(refused());
            };
            let Ok(pin) = directory::Root::open(parent) else {
                continue;
            };
            for part in parent.ancestors().take_while(|d| *d != drive) {
                protection::protected(&directory::Root::open(part)?.directory)?;
            }
            let file = directory::selected(&path, false)?;
            protection::protected(&file)?;
            return Ok(Self {
                path,
                _pin: pin,
                _file: file,
            });
        }
        Err(io::ErrorKind::NotFound.into())
    }
}

struct Attributes(Vec<usize>);
impl Attributes {
    fn new(handles: &[HANDLE; 2], job: &OwnedHandle) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: query the exact allocation size, then provide suitably
        // aligned contiguous storage. Both attributes borrow values that
        // remain live through CreateProcessW and destruction of the list.
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut size);
            if !(1..=65536).contains(&size) {
                return Err(refused());
            }
            let mut buf = vec![0usize; size.div_ceil(size_of::<usize>())];
            let pointer = buf.as_mut_ptr().cast();
            if InitializeProcThreadAttributeList(pointer, 2, 0, &mut size) == 0 {
                return Err(io::Error::last_os_error());
            }
            let result = Self(buf);
            for &handle in handles {
                if SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            let set = |key: u32, p: *const std::ffi::c_void, n| {
                UpdateProcThreadAttribute(pointer, 0, key as usize, p, n, null_mut(), null_mut())
            };
            if set(
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                handles.as_ptr().cast(),
                size_of_val(handles),
            ) == 0
                || set(
                    PROC_THREAD_ATTRIBUTE_JOB_LIST,
                    std::ptr::from_ref(job).cast(),
                    size_of::<HANDLE>(),
                ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(result)
        }
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: this allocation contains the initialized attribute list.
        unsafe {
            DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast());
        }
    }
}

fn private_job() -> io::Result<OwnedHandle> {
    // SAFETY: the new unnamed job is non-inheritable. It has exactly one
    // owner and is configured before the primary thread can execute.
    unsafe {
        let h = CreateJobObjectW(null(), null());
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(h);
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            h,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&info).cast(),
            size_of_val(&info) as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
}

struct Profile {
    path: PathBuf,
    root: Option<directory::Root>,
    identity: Option<crate::browser::handshake::ProfileIdentity>,
    skip_drop_cleanup: bool,
}
impl Profile {
    /// Atomically create a brand-new ephemeral profile directory, verify its
    /// private DACL, and capture its pinned `directory::Root` + OS identity in
    /// one ownership unit (`P1 #1`, `P1 #2`).
    fn create(prefix: &str) -> Result<(PathBuf, Self), OpenError> {
        let local_app_data = local_app_data_root().map_err(|_| OpenError::CleanPreSpawn)?;
        let path = local_app_data.join(format!("{prefix}{}", uuid::Uuid::new_v4()));
        if !matches!(path.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound) {
            return Err(OpenError::CleanPreSpawn);
        }
        let root = match crate::store::migrate::create_and_pin_private_directory(&path) {
            Ok(root) => root,
            Err((_, true)) => return Err(OpenError::CleanupFailed),
            Err((_, false)) => return Err(OpenError::CleanPreSpawn),
        };
        let identity =
            crate::browser::handshake::ProfileIdentity::from_handle(root.directory.as_handle());
        Ok((
            local_app_data,
            Self {
                path,
                root: Some(root),
                identity,
                skip_drop_cleanup: false,
            },
        ))
    }

    fn remove_verified(&mut self) -> Result<(), String> {
        let Some(root) = self.root.take() else {
            return match crate::browser::handshake::path_definitely_absent(&self.path) {
                Ok(true) => Ok(()),
                Ok(false) => Err("临时 Profile 句柄已消耗但目录仍存在".into()),
                Err(e) => Err(e),
            };
        };
        if !root.same_directory(&self.path) {
            return Err("临时 Profile 目录身份校验失败，拒绝盲删".into());
        }
        let Some(expected_id) = self.identity.or_else(|| {
            crate::browser::handshake::ProfileIdentity::from_handle(root.directory.as_handle())
        }) else {
            return Err("无法读取临时 Profile 目录身份标识，拒绝盲删".into());
        };
        // Release the pinned directory handle BEFORE removing the directory on Windows;
        // otherwise our own open HANDLE blocks `remove_dir_all`.
        drop(root);
        let mut last_err = None;
        for _ in 0..40 {
            match crate::browser::handshake::path_definitely_absent(&self.path) {
                Ok(true) => return Ok(()),
                Err(e) => {
                    last_err = Some(e);
                    thread::sleep(Duration::from_millis(25));
                    continue;
                }
                Ok(false) => {}
            }
            // Revalidate exact OS directory identity + non-reparse invariant BEFORE
            // EVERY deletion attempt so a replacement directory can never be removed (`P1 #2`).
            if !expected_id.matches(&self.path) {
                return Err(
                    "临时 Profile 目录身份在清理重试期间发生变化，拒绝删除已替换目录".into(),
                );
            }
            match std::fs::remove_dir_all(&self.path) {
                Ok(()) => match crate::browser::handshake::path_definitely_absent(&self.path) {
                    Ok(true) => return Ok(()),
                    Ok(false) => last_err = Some("目录删除后仍可观察到残留".to_owned()),
                    Err(e) => last_err = Some(e),
                },
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    match crate::browser::handshake::path_definitely_absent(&self.path) {
                        Ok(true) => return Ok(()),
                        Ok(false) => last_err = Some("目录删除后仍可观察到残留".to_owned()),
                        Err(err) => last_err = Some(err),
                    }
                }
                Err(e) => {
                    last_err = Some(e.to_string());
                }
            }
            thread::sleep(Duration::from_millis(25));
        }
        Err(format!(
            "临时 Profile 目录删除失败: {}",
            last_err.unwrap_or_else(|| "unknown error".into())
        ))
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        if !self.skip_drop_cleanup {
            let _ = self.remove_verified();
        }
    }
}

pub(super) struct Chrome {
    process: OwnedHandle,
    job: OwnedHandle,
    profile: Profile,
    terminated: bool,
}
impl Chrome {
    pub(super) fn open(
        input: HANDLE,
        output: HANDLE,
        handshake: crate::browser::handshake::LaunchHandshake,
    ) -> Result<Self, OpenError> {
        let exe = Installation::open().map_err(|_| OpenError::CleanPreSpawn)?;
        let (local_app_data, mut profile) = Profile::create(handshake.profile.profile_prefix())?;
        let abort_pre_spawn = |profile: &mut Profile| -> OpenError {
            if profile.remove_verified().is_ok() {
                OpenError::CleanPreSpawn
            } else {
                OpenError::CleanupFailed
            }
        };
        let home = profile.path.clone();
        // Chrome 136+ / 159 enforces that `--user-data-dir` is distinct from
        // `%LOCALAPPDATA%\Google\Chrome\User Data` AND verifies `LOCALAPPDATA`
        // against the real OS known folder to prevent cookie-theft bypasses.
        // Keep `--user-data-dir` in `<home>\profile`, isolate `APPDATA`/`TEMP`/`TMP`
        // in `<home>\env`, and pass the real `FOLDERID_LocalAppData` as `LOCALAPPDATA`.
        let user_data_dir = home.join("profile");
        let env_dir = home.join("env");
        if crate::store::migrate::private_directory(&user_data_dir).is_err()
            || crate::store::migrate::private_directory(&env_dir).is_err()
        {
            return Err(abort_pre_spawn(&mut profile));
        }
        let h = |handle: HANDLE| u32::try_from(handle as usize).map_err(|_| refused());
        let (Ok(h_in), Ok(h_out)) = (h(input), h(output)) else {
            return Err(abort_pre_spawn(&mut profile));
        };
        let mut command = OsString::from("\"");
        command.push(&exe.path);
        command.push("\" \"--user-data-dir=");
        command.push(&user_data_dir);
        command.push(format!(
            "\" --remote-debugging-pipe --remote-debugging-io-pipes={h_in},{h_out}"
        ));
        for flag in crate::browser::FLAGS {
            command.push(" ");
            command.push(flag);
        }
        for extra in handshake.extra_chrome_flags() {
            command.push(" ");
            if extra.contains(' ') {
                command.push("\"");
                command.push(&extra);
                command.push("\"");
            } else {
                command.push(&extra);
            }
        }
        let (Ok(mut command), Ok(app), Ok(cwd), Ok(system)) = (
            directory::wide(Path::new(&command)),
            directory::wide(&exe.path),
            directory::wide(&home),
            windows(),
        ) else {
            return Err(abort_pre_spawn(&mut profile));
        };
        let mut env = Vec::<u16>::new();
        for (k, v) in [
            ("APPDATA", &env_dir),
            ("LOCALAPPDATA", &local_app_data),
            ("PATH", &system.join("System32")),
            ("SystemRoot", &system),
            ("TEMP", &env_dir),
            ("TMP", &env_dir),
        ] {
            env.extend(k.encode_utf16());
            env.push('=' as u16);
            env.extend(v.as_os_str().encode_wide());
            env.push(0);
        }
        env.push(0);
        let Ok(job) = private_job() else {
            return Err(abort_pre_spawn(&mut profile));
        };
        let handles = [input, output];
        let Ok(mut attributes) = Attributes::new(&handles, &job) else {
            return Err(abort_pre_spawn(&mut profile));
        };
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attributes.0.as_mut_ptr().cast();
        let mut process = PROCESS_INFORMATION::default();
        // SAFETY: every UTF-16 input is terminated, the command line is
        // writable and the process output buffer has the documented size.
        // Both CDP handles and the job remain pinned for the entire call.
        let created = unsafe {
            CreateProcessW(
                app.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
                env.as_ptr().cast(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut process,
            ) != 0
        };
        drop(attributes);
        if !created {
            return Err(abort_pre_spawn(&mut profile));
        }
        // SAFETY: both handles were freshly returned and not yet owned.
        let (process_handle, primary) = unsafe {
            (
                OwnedHandle::from_raw_handle(process.hProcess),
                OwnedHandle::from_raw_handle(process.hThread),
            )
        };
        let result = Self {
            job,
            process: process_handle,
            profile,
            terminated: false,
        };
        // Always emit `CMS-BR02:<pid> <profile>\0` before resuming Chrome's primary
        // thread so the parent can pin PID-tree proxy ownership and verify profile cleanup.
        let reply = crate::browser::handshake::WorkerAck::format_frame(
            process.dwProcessId,
            &result.profile.path,
        );
        {
            let mut channel = std::io::stdout().lock();
            if channel.write_all(reply.as_bytes()).is_err() || channel.flush().is_err() {
                return Err(if result.shutdown_and_cleanup().is_ok() {
                    OpenError::CleanPreSpawn
                } else {
                    OpenError::CleanupFailed
                });
            }
        }
        // SAFETY: this is the live, suspended primary thread of our job.
        if unsafe { ResumeThread(primary.as_raw_handle()) } != 1 {
            return Err(if result.shutdown_and_cleanup().is_ok() {
                OpenError::CleanPreSpawn
            } else {
                OpenError::CleanupFailed
            });
        }
        Ok(result)
    }
    pub(super) fn alive(&self) -> bool {
        // SAFETY: query a live process handle without blocking.
        unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }
    /// Positive termination proof requiring explicit `WAIT_OBJECT_0` — NEVER
    /// accepts `WAIT_FAILED` as exited (`P1 #3`).
    fn confirmed_exited(&self) -> bool {
        // SAFETY: zero-timeout synchronization query on our owned process handle.
        unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_OBJECT_0 }
    }
    fn terminate_tree(&mut self) -> bool {
        if self.terminated {
            return self.confirmed_exited();
        }
        self.terminated = true;
        // SAFETY: only our dedicated job can be affected. Give the browser
        // a chance to honor Browser.close, then retire its full process tree.
        unsafe {
            if WaitForSingleObject(self.process.as_raw_handle(), 650) != WAIT_OBJECT_0 {
                let _ = TerminateJobObject(self.job.as_raw_handle(), 1);
                let _ = WaitForSingleObject(self.process.as_raw_handle(), 2000);
            }
        }
        self.confirmed_exited()
    }
    /// Deterministically terminate the Chrome job tree and verify ephemeral
    /// profile removal (never silently swallowing errors — `ROADMAP` §3.7).
    /// Preserves the profile directory if Chrome exit is not positively
    /// confirmed with `WAIT_OBJECT_0` (`P1 #3`).
    pub(super) fn shutdown_and_cleanup(mut self) -> Result<(), String> {
        let exited = self.terminate_tree();
        if !exited {
            self.profile.skip_drop_cleanup = true;
            return Err("Chrome 进程树在 TerminateJobObject 后未确认退出 (WAIT_OBJECT_0)".into());
        }
        self.profile.remove_verified()
    }
}
impl Drop for Chrome {
    fn drop(&mut self) {
        let _ = self.terminate_tree();
    }
}

#[cfg(test)]
#[test]
fn refuses_profile_chrome_redirects_and_script_names() {
    for path in [
        r"C:\Temp\chrome.exe",
        r"\\server\share\chrome.exe",
        r"chrome.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.cmd",
        r"C:\Program Files\Google\Chrome\Application\..\chrome.exe",
    ] {
        assert!(!trusted(Path::new(path)));
    }
}
