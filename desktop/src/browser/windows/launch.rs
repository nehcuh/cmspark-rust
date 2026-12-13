//! The supervisor never runs a shell. The browser starts suspended, in
//! a private job with kill-on-close, with an explicit two-handle list.
use super::*;
use crate::library::directory;
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::{
    Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation},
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

fn profile() -> io::Result<PathBuf> {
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
    let path = home.join(format!("cmspark-browser-{}", uuid::Uuid::new_v4()));
    if !matches!(path.symlink_metadata(),Err(e) if e.kind()==io::ErrorKind::NotFound) {
        return Err(refused());
    }
    crate::store::migrate::private_directory(&path).map_err(|_| refused())?;
    Ok(path)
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

struct Profile(PathBuf, Option<directory::Root>);
impl Drop for Profile {
    fn drop(&mut self) {
        if !self
            .1
            .take()
            .is_some_and(|root| root.same_directory(&self.0))
        {
            return;
        }
        for _ in 0..25 {
            if std::fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}

pub(super) struct Chrome {
    process: OwnedHandle,
    job: OwnedHandle,
    _profile: Profile,
}
impl Chrome {
    pub(super) fn open(input: HANDLE, output: HANDLE) -> io::Result<Self> {
        let exe = Installation::open()?;
        let path = profile()?;
        let pin = directory::Root::open(&path)?;
        let profile = Profile(path, Some(pin));
        let home = &profile.0;
        let h = |handle: HANDLE| u32::try_from(handle as usize).map_err(|_| refused());
        let mut command = OsString::from("\"");
        command.push(&exe.path);
        command.push("\" \"--user-data-dir=");
        command.push(home);
        command.push(format!(
            "\" --remote-debugging-pipe --remote-debugging-io-pipes={},{}",
            h(input)?,
            h(output)?
        ));
        for flag in crate::browser::FLAGS {
            command.push(" ");
            command.push(flag);
        }
        #[cfg(test)]
        command
            .push(" --headless=new \"--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1\"");
        let mut command = directory::wide(Path::new(&command))?;
        let app = directory::wide(&exe.path)?;
        let cwd = directory::wide(home)?;
        let system = windows()?;
        let mut env = Vec::<u16>::new();
        for (k, v) in [
            ("APPDATA", home),
            ("LOCALAPPDATA", home),
            ("PATH", &system.join("System32")),
            ("SystemRoot", &system),
            ("TEMP", home),
            ("TMP", home),
            ("USERPROFILE", home),
        ] {
            env.extend(k.encode_utf16());
            env.push('=' as u16);
            env.extend(v.as_os_str().encode_wide());
            env.push(0);
        }
        env.push(0);
        let job = private_job()?;
        let handles = [input, output];
        let mut attributes = Attributes::new(&handles, &job)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attributes.0.as_mut_ptr().cast();
        let mut process = PROCESS_INFORMATION::default();
        // SAFETY: every UTF-16 input is terminated, the command line is
        // writable and the process output buffer has the documented size.
        // Both CDP handles and the job remain pinned for the entire call.
        unsafe {
            if CreateProcessW(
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
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        drop(attributes);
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
            _profile: profile,
        };
        #[cfg(test)]
        let reply = format!(
            "CMS-BR01:{} {}\0",
            process.dwProcessId,
            result._profile.0.display()
        );
        #[cfg(not(test))]
        let reply = "CMS-BR01\0";
        {
            let mut channel = std::io::stdout().lock();
            channel.write_all(reply.as_bytes())?;
            channel.flush()?;
        }
        // SAFETY: this is the live, suspended primary thread of our job.
        if unsafe { ResumeThread(primary.as_raw_handle()) } != 1 {
            return Err(refused());
        }
        Ok(result)
    }
    pub(super) fn alive(&self) -> bool {
        // SAFETY: query a live process handle without blocking.
        unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }
}
impl Drop for Chrome {
    fn drop(&mut self) {
        // SAFETY: only our dedicated job can be affected. Give the browser
        // a chance to honor Browser.close, then retire its full process tree.
        unsafe {
            WaitForSingleObject(self.process.as_raw_handle(), 650);
            TerminateJobObject(self.job.as_raw_handle(), 1);
            WaitForSingleObject(self.process.as_raw_handle(), 500);
        }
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
