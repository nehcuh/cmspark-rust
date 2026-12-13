use super::{Directory, IDLE, MAX, Shell};
use crate::store::private_test_dir;
use std::{
    fs,
    os::unix::io::AsRawFd,
    time::{Duration, Instant},
};

fn wait_for(shell: &mut Shell, expected: &str) {
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        shell.poll().unwrap();
        let text = shell.screen().contents();
        if text.contains(expected) {
            break;
        }
        assert!(Instant::now() < end, "expected {expected} in {text}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn real_pty_has_only_the_pinned_directory_and_private_environment() {
    let dir = private_test_dir();
    let mut sh = Shell::open(Directory::inspect(dir.path()).unwrap(), 72).unwrap();
    let home = sh._home.path().to_owned();
    wait_for(&mut sh, "$");
    assert_eq!(
        unsafe { libc::tcgetpgrp(sh.master.as_raw_fd()) },
        sh.child.as_ref().unwrap().id() as i32
    );
    sh.key("test -t 0 && test -t 1 && test -t 2 && test \"$HOME\" = \"$TMPDIR\" && test \"$HISTFILE\" = /dev/null && test -z \"$CARGO_HOME$SSH_AUTH_SOCK$RUSTUP_HOME\" && pwd > marker && printf 'PASS%s\\n' _PTY\r").unwrap();
    wait_for(&mut sh, "PASS_PTY");
    assert_eq!(
        fs::read_to_string(dir.path().join("marker"))
            .unwrap()
            .trim(),
        dir.path().canonicalize().unwrap().to_str().unwrap()
    );
    sh.typed -= IDLE;
    assert!(sh.key("x").is_err());
    sh.typed = Instant::now();
    sh.born -= MAX;
    assert!(sh.poll().is_err());
    drop(sh);
    assert!(!home.exists());
}

#[test]
fn pinned_directory_cannot_be_replaced_before_start() {
    let dir = private_test_dir();
    let root = dir.path().join("working");
    fs::create_dir(&root).unwrap();
    let selected = Directory::inspect(&root).unwrap();
    fs::rename(&root, dir.path().join("moved")).unwrap();
    fs::create_dir(&root).unwrap();
    assert!(Shell::open(selected, 72).is_err());
    fs::create_dir(dir.path().join(".hidden")).unwrap();
    assert!(Directory::inspect(&dir.path().join(".hidden")).is_err());
}
#[test]
fn dropping_a_session_stops_its_foreground_group_and_leaves_other_terminals_alive() {
    let dir = private_test_dir();
    let mut other = Shell::open(Directory::inspect(dir.path()).unwrap(), 72).unwrap();
    let mut own = Shell::open(Directory::inspect(dir.path()).unwrap(), 72).unwrap();
    wait_for(&mut other, "$");
    wait_for(&mut own, "$");
    let pid = own.child.as_ref().unwrap().id() as libc::pid_t;
    own.key("sleep 8 & echo $! > background; sleep 8\r")
        .unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    let foreground = loop {
        let fg = unsafe { libc::tcgetpgrp(own.master.as_raw_fd()) };
        if fg > 1 && fg != pid && unsafe { libc::getsid(fg) } == pid {
            break fg;
        }
        assert!(Instant::now() < end, "no foreground job");
        std::thread::sleep(Duration::from_millis(5));
    };
    let background = fs::read_to_string(dir.path().join("background"))
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    assert_eq!(unsafe { libc::getsid(background) }, pid);
    drop(own);
    for child in [pid, foreground, background] {
        while unsafe { libc::kill(child, 0) } == 0 {
            assert!(
                Instant::now() < end,
                "still alive: child {child}, session {pid}, foreground {foreground}, background {background}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    other.key("printf 'PASS%s\\n' _OTHER\r").unwrap();
    wait_for(&mut other, "PASS_OTHER");
}
#[test]
fn opaque_terminal_osc_payloads_never_reach_the_screen_parser() {
    let mut parser = vt100::Parser::new(2, 30, 0);
    let mut filter = super::Filter::default();
    for chunk in [
        b"A\x1b".as_slice(),
        b"]52;c;never-visible",
        b"\x07B\x1b]",
        b"8;;file://private",
        b"\x1b\\C",
    ] {
        parser.process(filter.strip(&mut chunk.to_vec()));
    }
    assert_eq!(parser.screen().contents(), "ABC");
    let _ = filter.strip(&mut b"\x1b]0;".to_owned());
    for _ in 0..64 {
        assert!(filter.strip(&mut [b'x'; 4096]).is_empty())
    }
}
