//! Only system-wide browser ELF images. Never look in PATH, honor a
//! CHROME_* override or execute a launcher script supplied by a package.
use super::*;
use std::{
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    path::Path,
};

const SYSTEM: [&str; 2] = ["/opt/google/chrome/chrome", "/usr/lib/chromium/chromium"];

pub(super) fn chrome() -> io::Result<&'static str> {
    SYSTEM
        .into_iter()
        .find(|name| trusted(Path::new(name)))
        .ok_or_else(|| io::ErrorKind::NotFound.into())
}

fn trusted(program: &Path) -> bool {
    if !SYSTEM.iter().any(|path| program.as_os_str() == *path) {
        return false;
    }
    trusted_image(program)
}

fn trusted_image(program: &Path) -> bool {
    for dir in program.ancestors().skip(1) {
        let Ok(info) = dir.symlink_metadata() else {
            return false;
        };
        if !info.is_dir() || info.uid() != 0 || info.mode() & 0o022 != 0 {
            return false;
        }
    }
    let Ok(mut file) = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(program)
    else {
        return false;
    };
    let Ok(info) = file.metadata() else {
        return false;
    };
    let mut bytes = [0; 20];
    let machine = match std::env::consts::ARCH {
        "aarch64" => 183,
        "x86_64" => 62,
        _ => return false,
    };
    info.is_file()
        && info.uid() == 0
        && info.nlink() == 1
        && info.mode() & 0o6022 == 0
        && info.mode() & 1 != 0
        && file.read_exact(&mut bytes).is_ok()
        && bytes.starts_with(b"\x7fELF\x02\x01\x01")
        && bytes[18..] == [machine, 0]
}

pub(super) fn image(pid: libc::pid_t) -> io::Result<(u64, u64)> {
    let stat = fs::metadata(format!("/proc/{pid}/exe"))?;
    Ok((stat.dev(), stat.ino()))
}

pub(super) fn peer(fd: RawFd, parent: libc::pid_t) -> io::Result<OwnedFd> {
    let fd = duplicate(fd)?;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut size = size_of_val(&cred) as libc::socklen_t;
    let mut addr = libc::sockaddr_un {
        sun_family: 0,
        sun_path: [0; 108],
    };
    let mut length = size_of_val(&addr) as libc::socklen_t;
    // SAFETY: both output buffers and their lengths are exact. Only anonymous
    // socketpair endpoints created by this parent, under this UID, qualify.
    if unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &mut size,
        ) != 0
            || size as usize != size_of_val(&cred)
            || cred.pid != parent
            || cred.uid != libc::geteuid()
            || libc::getsockname(fd.as_raw_fd(), (&raw mut addr).cast(), &mut length) != 0
            || addr.sun_family != libc::AF_UNIX as libc::sa_family_t
            || length as usize != size_of::<libc::sa_family_t>()
    } {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(fd)
}

fn local_x11(s: &str) -> bool {
    let Some(display) = s.strip_prefix(':') else {
        return false;
    };
    let digits = |n: &str| !n.is_empty() && n.len() <= 5 && n.bytes().all(|c| c.is_ascii_digit());
    if let Some((display, screen)) = display.split_once('.') {
        digits(display) && digits(screen)
    } else {
        digits(display)
    }
}

fn wayland() -> Option<std::path::PathBuf> {
    // SAFETY: geteuid takes no arguments.
    let uid = unsafe { libc::geteuid() };
    let dir = std::path::PathBuf::from(format!("/run/user/{uid}"));
    let name = std::env::var("WAYLAND_DISPLAY").ok()?;
    let name = Path::new(&name);
    let path = dir.join(name);
    let id = path.file_name()?.to_str()?.strip_prefix("wayland-")?;
    if path.parent() != Some(&dir) || id.is_empty() || !id.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let runtime = dir.symlink_metadata().ok()?;
    let socket = path.symlink_metadata().ok()?;
    (runtime.is_dir()
        && runtime.uid() == uid
        && runtime.mode() & 0o077 == 0
        && socket.file_type().is_socket()
        && socket.uid() == uid)
        .then_some(path)
}

pub(super) fn display(command: &mut Command) -> io::Result<()> {
    if let Some(socket) = wayland() {
        command.env("WAYLAND_DISPLAY", socket);
        return Ok(());
    }
    if let Ok(s) = std::env::var("DISPLAY")
        && local_x11(&s)
    {
        command.env("DISPLAY", s);
        if let Some(auth) = std::env::var_os("XAUTHORITY")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".Xauthority")))
            && auth.is_absolute()
            && auth.symlink_metadata().is_ok_and(|m| {
                m.is_file() && m.mode() & 0o077 == 0
                // SAFETY: geteuid takes no arguments.
                && m.uid() == unsafe {libc::geteuid()}
            })
        {
            command.env("XAUTHORITY", auth);
        }
        return Ok(());
    }
    if cfg!(test) {
        return Ok(());
    }
    Err(io::ErrorKind::Unsupported.into())
}

pub(super) fn configure(
    command: &mut Command,
    profile: &Path,
    headless_isolated: bool,
) -> io::Result<()> {
    if !headless_isolated {
        display(command)?;
    }
    command
        .arg("--password-store=basic")
        .env("XDG_CONFIG_HOME", profile)
        .env("XDG_CACHE_HOME", profile)
        .env("XDG_DATA_HOME", profile)
        .env("XDG_RUNTIME_DIR", profile)
        .current_dir(profile);
    if !cfg!(test) && !headless_isolated {
        command.arg(if wayland().is_some() {
            "--ozone-platform=wayland"
        } else {
            "--ozone-platform=x11"
        });
    }
    let worker = std::process::id() as libc::pid_t;
    // SAFETY: only async-signal-safe Linux syscalls in the post-fork child.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0
                || libc::getppid() != worker
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_environment_path_remote_display_or_fake_browser() {
        for name in [
            "chromium",
            "/usr/bin/chromium",
            "/tmp/chrome",
            "/opt/google/chrome/../chrome/chrome",
            "/usr/lib/chromium/./chromium",
        ] {
            assert!(!trusted(Path::new(name)));
        }
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("chrome");
        fs::write(&fake, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&fake, Permissions::from_mode(0o755)).unwrap();
        assert!(!trusted_image(&fake));
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink("/bin/sh", &alias).unwrap();
        assert!(!trusted_image(&alias));
        assert!(local_x11(":0.0") && local_x11(":129"));
        for denied in ["", ":", "localhost:0", ":0.0.0", ":1/path", "::1", ":2\n"] {
            assert!(!local_x11(denied));
        }
    }
}
