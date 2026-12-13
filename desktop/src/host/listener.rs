//! Darwin closes CLOEXEC only after pre_exec. A concurrent terminal or SDK
//! fork can otherwise keep a just-consumed, one-shot listener accepting TCP
//! during setup. Set the Darwin close-on-fork flag as soon as we bind.
use std::{io, net::TcpListener, os::fd::AsRawFd};

// Darwin <sys/fcntl.h>. libc 0.2 does not export this flag yet.
const FD_CLOFORK: libc::c_int = 2;

pub(crate) fn isolate(listener: &TcpListener) -> io::Result<()> {
    let fd = listener.as_raw_fd();
    // SAFETY: the caller retains the sole listener until the flags are set.
    // Only fcntl's integer flag commands are used here.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC | FD_CLOFORK) < 0 {
            let err = io::Error::last_os_error();
            // Older Darwin kernels only know close-on-exec. No flag may
            // weaken the descriptor's original close-on-exec guarantee.
            if err.raw_os_error() != Some(libc::EINVAL) || flags & libc::FD_CLOEXEC == 0 {
                return Err(err);
            }
        }
    }
    Ok(())
}

#[test]
fn listener_is_not_inherited_during_terminal_pre_exec() {
    use std::{os::unix::process::CommandExt, process::Command};
    let socket = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    isolate(&socket).unwrap();
    let fd = socket.as_raw_fd();
    // SAFETY: fd is held by socket, pre_exec uses only async-signal-safe
    // system calls. On older kernels only CLOEXEC may be observable.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);
        if flags & FD_CLOFORK != 0 {
            let mut cmd = Command::new("/usr/bin/true");
            cmd.pre_exec(move || {
                if libc::fcntl(fd, libc::F_GETFD) >= 0 {
                    return Err(io::Error::from_raw_os_error(libc::EBUSY));
                }
                Ok(())
            });
            assert!(cmd.status().unwrap().success());
        }
    }
}
