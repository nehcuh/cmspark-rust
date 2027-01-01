use super::*;
use std::{fs, os::unix::fs::PermissionsExt};
use tempfile::{Builder, TempDir};

fn directory() -> TempDir {
    Builder::new()
        .prefix("invoke-")
        .tempdir_in(if cfg!(target_os = "macos") {
            "/private/tmp"
        } else {
            "/tmp"
        })
        .unwrap()
}
fn fixture(root: &Path, body: &str) -> PathBuf {
    let p = root.join("test-server");
    fs::write(&p, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
    p
}
fn prepare(exe: &str, dir: &Path, argv: &str) -> Result<Prepared> {
    Prepared::inspect(Mode::Terminal, Path::new(exe), dir, argv, "", "")
}
#[test]
fn working_directory_and_argument_boundaries_are_preserved() {
    let dir = directory();
    let stop = AtomicBool::new(false);
    assert_eq!(
        prepare("/bin/pwd", dir.path(), "")
            .unwrap()
            .execute(&stop)
            .unwrap()
            .trim(),
        dir.path().to_str().unwrap()
    );
    let cmd = prepare("/usr/bin/printf", dir.path(), r#"["%s","space * $HOME"]"#).unwrap();
    assert!(cmd.preview.contains("space * $HOME"));
    assert_eq!(cmd.execute(&stop).unwrap(), "space * $HOME");
    let env = prepare("/usr/bin/env", dir.path(), "")
        .unwrap()
        .execute(&stop)
        .unwrap();
    assert!(!env.contains("HOME="));
    assert!(!env.contains("CARGO_"));
    assert!(
        prepare("/usr/bin/false", dir.path(), "")
            .unwrap()
            .execute(&stop)
            .is_err()
    )
}
#[test]
fn changed_paths_expiry_and_hidden_argv_require_new_review() {
    let dir = directory();
    for args in ["{}", "[1]", r#"["hidden\u200B"]"#, r#"["start\u001bend"]"#] {
        assert!(prepare("/bin/pwd", dir.path(), args).is_err())
    }
    assert!(prepare("/bin/pwd", Path::new("/"), "").is_err());
    let file = fixture(dir.path(), "echo original");
    let old = prepare(file.to_str().unwrap(), dir.path(), "").unwrap();
    fs::rename(&file, dir.path().join("original")).unwrap();
    fixture(dir.path(), "echo different");
    let stop = AtomicBool::new(false);
    assert_eq!(old.execute(&stop).unwrap_err(), CHANGED);
    let mut expired = prepare("/bin/pwd", dir.path(), "").unwrap();
    expired.created -= Duration::from_secs(91);
    assert!(expired.execute(&stop).unwrap_err().contains("超时"));
    let sub = dir.path().join("approved");
    fs::create_dir(&sub).unwrap();
    let cmd = prepare("/bin/pwd", &sub, "").unwrap();
    fs::rename(&sub, dir.path().join("other")).unwrap();
    fs::create_dir(&sub).unwrap();
    assert_eq!(cmd.execute(&stop).unwrap_err(), CHANGED);
}
#[test]
fn cancellation_interrupts_blocked_read_and_kills_group() {
    let dir = directory();
    let file = fixture(dir.path(), "sleep 20 &\necho $$ > ready\nwait");
    let stop = AtomicBool::new(false);
    let cmd = prepare(file.to_str().unwrap(), dir.path(), "").unwrap();
    thread::scope(|s| {
        let runner = s.spawn(|| cmd.execute(&stop));
        let started = Instant::now();
        let pid = loop {
            if let Some(pid) = fs::read_to_string(dir.path().join("ready"))
                .ok()
                .and_then(|v| v.trim().parse::<i32>().ok())
            {
                break pid;
            }
            if started.elapsed() > Duration::from_secs(3) {
                stop.store(true, Ordering::Release);
                panic!("fixture did not start")
            }
            thread::sleep(Duration::from_millis(10))
        };
        stop.store(true, Ordering::Release);
        assert!(runner.join().unwrap().is_err());
        assert!(started.elapsed() < Duration::from_secs(4));
        assert!(pid > 1);
        // SAFETY: signal zero probes the fixture without delivering a signal.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    })
}
#[test]
fn bounded_output_and_invalid_lines() {
    let dir = directory();
    let stop = AtomicBool::new(false);
    let cmd = prepare("/usr/bin/yes", dir.path(), "").unwrap();
    assert!(cmd.execute(&stop).unwrap_err().contains("1 MiB"));
    let exe = fixture(dir.path(), "read -r line\necho invalid");
    let req = Prepared::inspect(Mode::List, &exe, dir.path(), "", "", "").unwrap();
    assert!(req.execute(&stop).is_err())
}
#[test]
fn real_pipes_mcp_and_acp() {
    let dir = directory();
    let stop = AtomicBool::new(false);
    let exe = fixture(
        dir.path(),
        r#"
read -r line
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}'
read -r line
case "$line" in *notifications/initialized*) ;; *) exit 1 ;; esac
read -r line
echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"list","inputSchema":{"type":"object"}}]}}'
read -r line
case "$line" in *tools/call*) ;; *) exit 1 ;; esac
echo '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"synthetic-result"}]}}'"#,
    );
    let req = Prepared::inspect(Mode::Call, &exe, dir.path(), "", "list", "{}").unwrap();
    assert!(req.execute(&stop).unwrap().contains("synthetic-result"));
    let exe = fixture(
        dir.path(),
        r#"
read -r line
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
read -r line
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"synthetic"}}'
read -r line
echo '{"jsonrpc":"2.0","id":"req","method":"session/request_permission","params":{}}'
read -r line
case "$line" in *cancelled*) ;; *) exit 1 ;; esac
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"synthetic","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"text-only"}}}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'"#,
    );
    let req = Prepared::inspect(Mode::Agent, &exe, dir.path(), "", "test", "").unwrap();
    assert!(
        req.execute(&stop).is_err(),
        "a denied request cannot be reported as completed"
    )
}

#[test]
fn mcp_preview_shows_canonical_arguments_and_refuses_encoded_controls() {
    let dir = directory();
    let inspect = |json: &str| {
        Prepared::inspect(
            Mode::Call,
            Path::new("/bin/pwd"),
            dir.path(),
            "",
            "look",
            json,
        )
    };
    for invalid in [
        r#"{"item":["\u200b"]}"#,
        r#"{"\u200b":42}"#,
        r#"{"item":{"sub":"\u0073k-1234567890"}}"#,
    ] {
        assert!(inspect(invalid).is_err())
    }
    let p = inspect(r#"{"param":1,"param":2,"tag":"\u0061"}"#).unwrap();
    assert!(p.preview.ends_with(r#"{"param":2,"tag":"a"}"#))
}

#[test]
fn approval_requires_a_fresh_distinct_click_for_this_ticket() {
    let dir = directory();
    let mut p = prepare("/bin/pwd", dir.path(), "").unwrap();
    assert!(!p.can_confirm(p.ticket, 1));
    p.created -= Duration::from_secs(1);
    assert!(p.can_confirm(p.ticket, 1));
    assert!(!p.can_confirm(p.ticket, 2));
    assert!(!p.can_confirm(uuid::Uuid::new_v4(), 1));
    p.created -= Duration::from_secs(90);
    assert!(!p.can_confirm(p.ticket, 1))
}

#[test]
fn normal_terminal_exit_cleans_same_group_even_if_grandchild_keeps_stdout() {
    let dir = directory();
    let script = fixture(dir.path(), "sleep 15 &\necho $!\nexit 0");
    let begin = Instant::now();
    let output = prepare(script.to_str().unwrap(), dir.path(), "")
        .unwrap()
        .execute(&AtomicBool::new(false))
        .unwrap();
    let pid = output.trim().parse::<i32>().unwrap();
    assert!(pid > 1);
    loop {
        // SAFETY: probe only the fixture's child with signal zero.
        if unsafe { libc::kill(pid, 0) } < 0 {
            break;
        }
        assert!(
            begin.elapsed() < Duration::from_secs(2),
            "grandchild left behind"
        );
        thread::sleep(Duration::from_millis(10))
    }
    assert!(begin.elapsed() < Duration::from_secs(2));
}
#[test]
fn server_observes_eof_before_exit_and_scratch_is_ephemeral() {
    let dir = directory();
    let exe = fixture(
        dir.path(),
        r#"
test -n "$TMPDIR" && test "$HOME" = "$TMPDIR"
echo "$TMPDIR" > scratch
read -r line
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}'
read -r line
read -r line
echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[]}}'
if read -r line; then exit 2; fi
sleep 0.03
echo closed > closed"#,
    );
    let req = Prepared::inspect(Mode::List, &exe, dir.path(), "", "", "").unwrap();
    req.execute(&AtomicBool::new(false)).unwrap();
    assert!(dir.path().join("closed").is_file());
    let tmp = fs::read_to_string(dir.path().join("scratch")).unwrap();
    assert!(tmp.contains("cmspark-tool-") && !Path::new(tmp.trim()).exists());
}

#[test]
fn multiline_json_and_agent_text_remain_data_in_the_preview() {
    let dir = directory();
    let exe = Path::new("/bin/pwd");
    let p = Prepared::inspect(
        Mode::Call,
        exe,
        dir.path(),
        "[\n\t\"a\\nb\"\n]",
        "name",
        "{\r\n\"query\": \"first\\nsecond\"\r\n}",
    )
    .unwrap();
    assert!(
        p.preview.contains(r#"["a\nb"]"#) && p.preview.contains(r#"{"query":"first\nsecond"}"#)
    );
    let a = Prepared::inspect(Mode::Agent, exe, dir.path(), "", "hi\n\tthere", "").unwrap();
    assert!(a.preview.contains(r#""hi\n\tthere""#));
    assert!(Prepared::inspect(Mode::Read, exe, dir.path(), "", "hi\nthere", "").is_err());
    assert!(Prepared::inspect(Mode::Agent, exe, dir.path(), "", "hi\u{001b}x", "").is_err())
}
#[test]
fn program_alias_preserves_argv_zero_but_must_match_the_target() {
    use std::os::unix::fs::symlink;
    let dir = directory();
    let path = dir.path().join("approved-alias");
    symlink("/bin/sh", &path).unwrap();
    let inspect = || {
        prepare(
            path.to_str().unwrap(),
            dir.path(),
            r#"["-c","printf %s \"$0\""]"#,
        )
        .unwrap()
    };
    let cmd = inspect();
    assert!(cmd.preview.contains("approved-alias"));
    assert_eq!(
        cmd.execute(&AtomicBool::new(false)).unwrap(),
        path.to_str().unwrap()
    );
    let old = inspect();
    fs::remove_file(&path).unwrap();
    symlink("/bin/pwd", &path).unwrap();
    assert_eq!(old.execute(&AtomicBool::new(false)).unwrap_err(), CHANGED)
}

#[test]
fn verbose_errors_are_drained_and_only_a_classified_hint_is_visible() {
    let dir = directory();
    let exe = fixture(
        dir.path(),
        "echo 'ModuleNotFoundError: private-prompt' >&2\nhead -c 262144 /dev/zero >&2\nexit 1",
    );
    let err = prepare(exe.to_str().unwrap(), dir.path(), "")
        .unwrap()
        .execute(&AtomicBool::new(false))
        .unwrap_err();
    assert!(err.contains("虚拟环境"), "{err}");
    assert!(!err.contains("private"));
}
