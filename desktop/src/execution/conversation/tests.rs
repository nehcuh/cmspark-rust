use super::super::profile::{Profile, Target};
use super::*;
use std::os::unix::fs::PermissionsExt;

const TOKEN: &str = "explicit-synthetic-token";
fn temporary(tail: &str) -> (tempfile::TempDir, Profile) {
    let dir = crate::store::private_test_dir();
    let exe = dir.path().join("synthetic-stdio");
    let script = format!(
        r#"#!/bin/sh
set -eu
test "$FIXTURE_TOKEN" = "{TOKEN}"
echo $$ > pid
read -r request
echo '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":"2025-06-18","capabilities":{{"tools":{{}}}}}}}}'
read -r request
read -r request
echo '{{"jsonrpc":"2.0","id":2,"result":{{"tools":[]}}}}'
{tail}
"#
    );
    std::fs::write(&exe, script).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
    let p = Profile::new(
        "first",
        Target::Program {
            agent: false,
            program: exe,
            root: dir.path().to_owned(),
            args: "[]".into(),
        },
        false,
        TOKEN,
        "FIXTURE_TOKEN",
    )
    .unwrap();
    (dir, p)
}
fn approval(c: &Conversation, p: &Profile) -> Prepared {
    let mut prepared = p.prepare(Mode::List, "", "").unwrap();
    c.attach(&mut prepared).unwrap();
    prepared
}
fn send(p: Prepared, stop: &AtomicBool, value: &str) -> Result<String> {
    p.execute_with(stop, |_| Ok(Zeroizing::new(value.to_owned())))
}
fn wait(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(3);
    while !ready() {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(5));
    }
}
fn stopped(dir: &tempfile::TempDir) {
    let id = std::fs::read_to_string(dir.path().join("pid"))
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    assert!(id > 1);
    // SAFETY: signal 0 observes only the synthetic child's continued existence.
    wait(|| unsafe { libc::kill(id, 0) != 0 });
}

#[test]
fn a_changed_credential_ends_the_scope_without_sending_any_followup() {
    let (dir, p) = temporary("if read -r request; then touch unexpected; fi");
    let c = Conversation::new(&p).unwrap();
    let stopped_token = AtomicBool::new(false);
    let first = approval(&c, &p);
    assert!(!dir.path().join("pid").exists());
    assert!(
        send(first, &stopped_token, TOKEN)
            .unwrap()
            .contains("tools")
    );
    let mut other = p.clone();
    other.name = "other".into();
    assert!(
        c.attach(&mut other.prepare(Mode::List, "", "").unwrap())
            .is_err()
    );
    let outcome = send(approval(&c, &p), &stopped_token, "synthetic-rotated").unwrap_err();
    assert!(!outcome.contains(TOKEN) && !outcome.contains("synthetic-rotated"));
    assert!(!c.active());
    stopped(&dir);
    assert!(!dir.path().join("unexpected").exists());
}

#[test]
fn stale_previews_never_ask_for_credentials_or_launch_a_process() {
    let (dir, p) = temporary("exit 0");
    let c = Conversation::new(&p).unwrap();
    let stale = approval(&c, &p);
    drop(c);
    assert!(
        stale
            .execute_with(&AtomicBool::new(false), |_| panic!(
                "obsolete credential lookup"
            ))
            .is_err()
    );
    assert!(!dir.path().join("pid").exists());
}

#[test]
fn unsolicited_rpc_results_cannot_satisfy_the_next_turn_or_restart_a_server() {
    let (dir, p) = temporary(
        r#"echo '{"jsonrpc":"2.0","id":3,"result":{"tools":[]}}'
read -r request"#,
    );
    let c = Conversation::new(&p).unwrap();
    let _ = send(approval(&c, &p), &AtomicBool::new(false), TOKEN);
    wait(|| !c.active());
    assert!(
        c.attach(&mut p.prepare(Mode::List, "", "").unwrap())
            .is_err()
    );
    stopped(&dir);
}

#[test]
fn cancellation_during_a_second_approval_reaps_the_same_process_and_its_pipe() {
    let (dir, p) = temporary("read -r request; touch second; sleep 8");
    let c = Conversation::new(&p).unwrap();
    let stop = AtomicBool::new(false);
    send(approval(&c, &p), &stop, TOKEN).unwrap();
    let second = approval(&c, &p);
    thread::scope(|s| {
        let task = s.spawn(|| send(second, &stop, TOKEN));
        wait(|| dir.path().join("second").exists());
        assert!(
            c.attach(&mut p.prepare(Mode::List, "", "").unwrap())
                .is_err()
        );
        stop.store(true, Ordering::Release);
        assert!(task.join().unwrap().is_err());
    });
    stopped(&dir);
    assert!(!c.active());
}

#[test]
fn closing_an_idle_owner_reaps_its_registered_stdio_group() {
    let (dir, p) = temporary("trap '' TERM; read -r request");
    let c = Conversation::new(&p).unwrap();
    let stop = AtomicBool::new(false);
    send(approval(&c, &p), &stop, TOKEN).unwrap();
    let pid = std::fs::read_to_string(dir.path().join("pid"))
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    assert_eq!(*c.0.group.lock().unwrap(), Some(pid));
    // A live MCP child never qualifies for direct ACP follow-ups.
    assert!(c.require_resident(&mut approval(&c, &p)).is_err());
    c.close();
    stopped(&dir);
    assert!(c.0.group.lock().unwrap().is_none());
    c.close();
    assert!(!c.active());
}

#[test]
fn direct_followup_uses_only_the_attached_live_acp_process() {
    let dir = fixture_project();
    let exe = dir.path().join("synthetic-acp");
    std::fs::write(
        &exe,
        r#"#!/bin/sh
set -eu
echo $$ > pid
read -r request
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
read -r request
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"one"}}'
for i in 3 4; do
    read -r request
    echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"one","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"answer"}}}}'
    echo '{"jsonrpc":"2.0","id":'"$i"',"result":{"stopReason":"end_turn"}}'
done
read -r request
"#,
    )
    .unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
    let p = Profile::new(
        "agent",
        Target::Program {
            agent: true,
            program: exe,
            root: dir.path().to_owned(),
            args: "[]".into(),
        },
        false,
        "",
        "",
    )
    .unwrap();
    let link = Conversation::new(&p).unwrap();
    let stop = AtomicBool::new(false);
    let mut first = p.prepare(Mode::Agent, "first", "").unwrap();
    link.attach(&mut first).unwrap();
    assert_eq!(first.execute(&stop).unwrap(), "answer");
    let pid = std::fs::read(dir.path().join("pid")).unwrap();
    let other = Conversation::new(&p).unwrap();
    let mut wrong = p.prepare(Mode::Agent, "other", "").unwrap();
    other.attach(&mut wrong).unwrap();
    assert!(link.require_resident(&mut wrong).is_err());
    let mut next = p.prepare(Mode::Agent, "next", "").unwrap();
    link.attach(&mut next).unwrap();
    link.require_resident(&mut next).unwrap();
    assert_eq!(next.execute(&stop).unwrap(), "answer");
    assert_eq!(std::fs::read(dir.path().join("pid")).unwrap(), pid);
    link.close();
    stopped(&dir);
}
