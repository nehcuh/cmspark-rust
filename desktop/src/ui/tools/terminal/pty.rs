//! macOS PTY owned solely by a foreground desktop interaction. There is no
//! constructor accepting a program, arguments, environment or initial input.
use crate::{Result, library::policy};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        io::AsRawFd,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};
use tempfile::TempDir;

const CHANGED: &str = "目录已变化，请重新选择。";
const BROKEN: &str = "终端连接中断，已停止本次会话。";
const ROWS: u16 = 16;
const IDLE: Duration = Duration::from_secs(15 * 60);
const MAX: Duration = Duration::from_secs(2 * 60 * 60);
// Darwin sys/ttycom.h, not exported by libc on macOS.
const TIOCPTYGNAME: libc::c_ulong = 0x4080_7453;
const TIOCSCTTY: libc::c_ulong = 0x2000_7461;
const TIOCSIG: libc::c_ulong = 0x2000_745f;

pub(super) struct Directory {
    pub path: PathBuf,
    fd: File,
}

impl Directory {
    pub fn inspect(path: &Path) -> Result<Self> {
        let path = path.canonicalize().map_err(|_| CHANGED)?;
        if policy::root(&path).is_none() {
            return Err("请选择一个具体的工作目录，不能选择主目录、隐藏或系统目录。".into());
        }
        let fd = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .map_err(|_| CHANGED)?;
        Ok(Self { path, fd })
    }

    fn current(&self) -> bool {
        let Some((a, b)) = self
            .fd
            .metadata()
            .ok()
            .zip(self.path.symlink_metadata().ok())
        else {
            return false;
        };
        b.is_dir()
            && (a.dev(), a.ino()) == (b.dev(), b.ino())
            && self.path.canonicalize().as_ref().ok() == Some(&self.path)
    }
}

fn pair(cols: u16) -> io::Result<(File, File)> {
    // Open both descriptors with CLOEXEC from the start. TIOCPTYGNAME avoids
    // ptsname's shared static buffer when other native tasks run concurrently.
    let master = File::options()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
        .open("/dev/ptmx")?;
    let fd = master.as_raw_fd();
    let mut name = [0u8; 128];
    // SAFETY: the descriptor stays live and the ioctl writes exactly 128 bytes.
    if unsafe {
        libc::grantpt(fd) != 0
            || libc::unlockpt(fd) != 0
            || libc::ioctl(fd, TIOCPTYGNAME, name.as_mut_ptr()) != 0
    } {
        return Err(io::Error::last_os_error());
    }
    let len = name
        .iter()
        .position(|&b| b == 0)
        .ok_or(io::ErrorKind::InvalidData)?;
    let slave = File::options()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(OsStr::from_bytes(&name[..len]))?;
    let size = libc::winsize {
        ws_row: ROWS,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCSWINSZ receives a pointer to the specified winsize.
    if unsafe { libc::ioctl(slave.as_raw_fd(), libc::TIOCSWINSZ, &size) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((master, slave))
}

// The vte parser's OSC buffer can grow until a terminator arrives. Drop
// these non-display sequences before parsing, including across read chunks.
#[derive(Default)]
enum Filter {
    #[default]
    Text,
    Escape,
    Osc,
}
impl Filter {
    fn strip<'a>(&mut self, bytes: &'a mut [u8]) -> &'a [u8] {
        let mut n = 0;
        for i in 0..bytes.len() {
            let byte = bytes[i];
            match (&*self, byte) {
                (_, 0x1b) => *self = Self::Escape,
                (Self::Escape, b']') => {
                    *self = Self::Osc;
                    bytes[n] = 0x18; // Cancel pending ESC.
                    n += 1;
                    continue;
                }
                (Self::Osc, 0x07 | 0x18 | 0x1a) => {
                    *self = Self::Text;
                    continue;
                }
                (Self::Osc, _) => continue,
                (Self::Escape, 0x18 | 0x1a | 0x20..=0x7e) => *self = Self::Text,
                _ => {}
            }
            bytes[n] = byte;
            n += 1;
        }
        &bytes[..n]
    }
}

pub(super) struct Shell {
    master: File,
    device: u32,
    child: Option<Child>,
    _home: TempDir,
    parser: vt100::Parser,
    filter: Filter,
    born: Instant,
    typed: Instant,
}

impl Shell {
    pub fn open(dir: Directory, cols: u16) -> Result<Self> {
        if !dir.current() {
            return Err(CHANGED.into());
        }
        Self::spawn(dir, cols).map_err(|_| "无法启动本机终端，请重新选择工作目录。".into())
    }
    fn spawn(dir: Directory, cols: u16) -> io::Result<Self> {
        let (master, slave) = pair(cols)?;
        let device = slave.metadata()?.rdev() as u32;
        let home = tempfile::Builder::new()
            .prefix("cmspark-tty-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let mut cmd = Command::new("/bin/bash");
        cmd.args(["--noprofile", "--norc", "-i"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("HOME", home.path())
            .env("TMPDIR", home.path())
            .env("PWD", &dir.path)
            .env("LANG", "en_US.UTF-8")
            .env("TERM", "xterm")
            .env("PS1", "$ ")
            .env("HISTFILE", "/dev/null")
            .env("INPUTRC", "/dev/null")
            .stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(slave);
        // SAFETY: no allocations or locks before exec. The pinned directory
        // descriptor remains open; fd 0 is our slave after stdio redirection.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fchdir(dir.fd.as_raw_fd()) != 0
                    || libc::setsid() < 0
                    || libc::ioctl(0, TIOCSCTTY, 0) != 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn()?;
        let now = Instant::now();
        Ok(Self {
            master,
            device,
            child: Some(child),
            _home: home,
            parser: vt100::Parser::new(ROWS, cols, 0),
            filter: Filter::default(),
            born: now,
            typed: now,
        })
    }

    pub fn application_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }

    fn check_time(&self) -> Result<()> {
        if self.born.elapsed() >= MAX || self.typed.elapsed() >= IDLE {
            return Err("本次终端已超时并关闭。".into());
        }
        Ok(())
    }

    pub fn key(&mut self, key: &str) -> Result<()> {
        self.check_time()?;
        // A partial or rejected keystroke must not silently change a command.
        self.master.write_all(key.as_bytes()).map_err(|_| BROKEN)?;
        self.typed = Instant::now();
        Ok(())
    }
    pub fn poll(&mut self) -> Result<bool> {
        self.check_time()?;
        let Some(child) = &mut self.child else {
            return Err(BROKEN.into());
        };
        if child.try_wait().map_err(|_| BROKEN)?.is_some() {
            self.child = None;
            return Err("本机终端已退出。".into());
        }
        let mut changed = false;
        let mut buf = [0; 4096];
        // Keep output and CPU bounded even if a program never stops writing.
        for _ in 0..4 {
            match self.master.read(&mut buf) {
                Ok(0) => return Err(BROKEN.into()),
                Ok(n) => {
                    self.parser.process(self.filter.strip(&mut buf[..n]));
                    changed = true;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.raw_os_error() == Some(libc::EIO) => {
                    return Err("本机终端已退出。".into());
                }
                Err(_) => return Err(BROKEN.into()),
            }
        }
        Ok(changed)
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        let pid = child.id() as libc::pid_t;
        let fd = self.master.as_raw_fd();
        // SAFETY: unreaped child keeps its PID reserved. Never signal an
        // arbitrary group number from tcgetpgrp. TIOCSIG targets the private
        // controlling TTY's foreground group in the kernel.
        unsafe {
            if pid > 1 && libc::getsid(pid) == pid && libc::getpgid(pid) == pid {
                let fg = libc::tcgetpgrp(fd);
                // Bash job control also assigns *background* jobs to other
                // groups. Enumerate only this PTY; never use a parent PID,
                // process name or unverified TTY group as authority.
                const PROC_TTY_ONLY: u32 = 3; // Darwin sys/proc_info.h
                let mut jobs = [0i32; 1024];
                let n = libc::proc_listpids(
                    PROC_TTY_ONLY,
                    self.device,
                    jobs.as_mut_ptr().cast(),
                    size_of_val(&jobs) as i32,
                );
                for &job in jobs.iter().take(n.max(0) as usize / size_of::<i32>()) {
                    if job <= 1 || job == pid || libc::getsid(job) != pid {
                        continue;
                    }
                    let group = libc::getpgid(job);
                    if group > 1
                        && group != pid
                        && group != fg
                        && libc::getpgid(group) == group
                        && libc::getsid(group) == pid
                    {
                        libc::kill(-group, libc::SIGKILL);
                    }
                }
                if fg > 1 && fg != pid && libc::getsid(fg) == pid && libc::getpgid(fg) == fg {
                    libc::ioctl(fd, TIOCSIG, libc::SIGKILL as libc::c_ulong);
                }
                // Interactive bash forwards SIGHUP to jobs, including paused ones.
                libc::kill(-pid, libc::SIGHUP);
            }
        }
        // Never wait for a terminal command on the GPUI thread. Kill only
        // our own unreaped child if the program ignored hangup.
        std::thread::spawn(move || {
            for _ in 0..12 {
                if !matches!(child.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }
}

#[cfg(test)]
mod tests;
